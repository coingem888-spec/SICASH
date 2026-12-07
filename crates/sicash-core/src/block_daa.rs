//! Block difficulty adjustment (DAA) for the PoW bootstrap phase.
//!
//! Implements ADR-062: block target **T = 60 s**, future-time limit
//! **F = 600 s**, primary DAA **ASERT with a 20-minute halflife**
//! (halflife = 2 x F, satisfying the DAA spec v1.0 hard rule), and
//! fallback **LWMA-MTP** (same F = 600 s).
//!
//! **This is NOT the puzzle difficulty in [`crate::difficulty`].**
//! That module adjusts the difficulty of the protocol-generated
//! hash puzzles that earn points inside an epoch (floor 8 bits, cap
//! 128 bits, target 10 solutions/epoch, 4x clamp per epoch). This
//! module adjusts the difficulty of *blocks* — how hard it is to
//! mine the next block — as a function of observed block times.
//! The two mechanisms live in separate modules on purpose and must
//! stay separate: they measure different things (solution rate vs
//! block spacing) on different clocks (epochs vs blocks).
//!
//! # Representation
//!
//! Block difficulty is a **fixed-point scalar relative to genesis**,
//! `u128` in Q64.64 format: `GENESIS_BLOCK_DIFFICULTY` (= 1 << 64)
//! means difficulty 1, i.e. the genesis difficulty (ADR-062: D = 1).
//! Difficulty 2.0 is twice as hard as genesis, 0.5 is half as hard.
//! All arithmetic is integer-only (u128, std only), matching the
//! style of [`crate::difficulty`]; there are no floats anywhere in
//! this module outside the tests.
//!
//! # ASERT (primary DAA)
//!
//! ASERT (Absolutely Scheduled Exponentially Rising Targets, the
//! Bitcoin Cash algorithm) anchored **absolutely at genesis**: the
//! difficulty of the block after the block at height `n` with
//! timestamp `t` is
//!
//! ```text
//! D = D_genesis * 2 ^ ((n * T - (t - t_genesis)) / halflife)
//! ```
//!
//! with `T = 60 s`, `halflife = 1200 s`, `D_genesis = 1`. Because the
//! formula depends only on the anchor and on the *current* height
//! and time — never on any intermediate difficulty — it cannot drift:
//! two chains that arrive at the same (height, time) get the same
//! difficulty regardless of the path they took to get there. The
//! previous difficulty is deliberately **not** an input.
//!
//! Consequences of the formula:
//! - Blocks exactly on target (`t - t_genesis == n * T`) keep D = 1.
//! - Fast blocks (`t - t_genesis < n * T`) raise D; slow blocks
//!   lower it. One halflife (20 min) of accumulated earliness
//!   doubles the difficulty; one halflife of lateness halves it.
//! - D may fall **below** 1 when blocks run slow (there is no floor
//!   at genesis difficulty — see "Choices for the ADR" below).
//!
//! The exponent is evaluated in units of 1/65536 (16 fractional
//! bits) and `2^x` for the fractional part is computed by binary
//! expansion against the table `POW2_FRACTION` of `2^(2^-k)` in
//! Q64.64. The quantisation error is below `2^-16` in the exponent
//! (about 0.001% in difficulty).
//!
//! ASERT uses the parent block's **raw timestamp**, not the median
//! time past. Timestamp manipulation is bounded by the future-time
//! limit F = 600 s, which is a *validation* rule (a block whose
//! timestamp is more than F ahead of the validator's clock is
//! rejected); it is not enforced here — these are pure functions
//! over caller-supplied timestamps.
//!
//! # LWMA-MTP (fallback DAA)
//!
//! The fallback is Zawy's LWMA (linearly weighted moving average)
//! over the last [`LWMA_WINDOW`] blocks, with solve times measured
//! on **median-time-past** (MTP) timestamps, hence LWMA-MTP:
//!
//! ```text
//! ST_i  = clamp(MTP_i - MTP_{i-1}, 1, 6 * T)   (seconds)
//! LWMA  = sum(ST_i * i) / sum(i),  i = 1..=M-1 (newest pair heaviest)
//! D_avg = sum(D_i * i) / sum(i)                (same weights)
//! D_new = D_avg * T / LWMA
//!
//! where M is the number of blocks in the window (at most
//! [`LWMA_WINDOW`): M blocks give M-1 solve times, so the weights
//! run 1..=M-1 and sum(i) = M*(M-1)/2.
//! ```
//!
//! `D_new` is additionally clamped to at most a 4x move from the
//! newest block's difficulty in one step. MTP is the median of the
//! last 11 block timestamps ([`median_time_past`]).
//!
//! When the fallback is used is a consensus-layer decision, not
//! made here: these functions only compute the value. (One natural
//! trigger is "the ASERT anchor history is unavailable", e.g. a
//! node syncing without genesis-anchored times; the coordinator
//! should record the trigger in the ADR.)
//!
//! # Choices for the ADR (decisions made here, to be recorded)
//!
//! 1. Difficulty is a Q64.64 fixed-point scalar relative to
//!    genesis D = 1, saturating at the u128 bounds (minimum
//!    `2^-64`, i.e. the value 1, never 0).
//! 2. ASERT takes the parent block's raw timestamp, not MTP.
//! 3. ASERT has no floor at D = 1: difficulty may fall below
//!    genesis when blocks are slow (Bitcoin-style: the pow limit
//!    is looser than genesis). If the protocol wants D >= 1, that
//!    is a one-line clamp.
//! 4. LWMA window N = 60 blocks (1 hour of history at T = 60 s),
//!    solve-time clamp [1 s, 6 * T], difficulty averaged with the
//!    same linear weights as the solve times (LWMA-2 style), and a
//!    4x per-block clamp on the result.
//! 5. MTP is the median of the last 11 timestamps (Bitcoin rule).
//! 6. `lwma_next_difficulty` returns `None` when fewer than 2
//!    blocks are supplied (no solve time exists); with 2..N blocks
//!    it uses whatever history is available, weighted the same way.

use crate::types::BlockHeader;

/// Target block spacing, in seconds (ADR-062).
pub const BLOCK_TARGET_SPACING_SECS: i64 = 60;

/// Future-time limit, in seconds (ADR-062): a block timestamp more
/// than this far ahead of the validator's clock is invalid. This is
/// a validation rule, not enforced by the pure functions here.
pub const DAA_FUTURE_LIMIT_SECS: i64 = 600;

/// ASERT halflife, in seconds (ADR-062): 20 minutes = 2 x F.
pub const ASERT_HALFLIFE_SECS: i64 = 1_200;

/// Genesis block difficulty: D = 1 (ADR-062), as a Q64.64 value.
pub const GENESIS_BLOCK_DIFFICULTY: u128 = DIFFICULTY_SCALE;

/// Scale of the Q64.64 fixed-point difficulty representation:
/// difficulty 1.0 is `1 << 64`.
pub const DIFFICULTY_SCALE: u128 = 1u128 << 64;

/// Number of blocks in the LWMA window (fallback DAA).
pub const LWMA_WINDOW: usize = 60;

/// Number of timestamps the median time past is taken over
/// (Bitcoin rule: last 11 blocks).
pub const MTP_WINDOW: usize = 11;

/// Maximum solve time counted by LWMA, as a multiple of the target
/// spacing (Zawy's clamp: solve times above 6 x T count as 6 x T).
pub const LWMA_MAX_SOLVE_TIME_FACTOR: i64 = 6;

/// Maximum difficulty move the LWMA fallback may make in one step,
/// as a factor (4x up or down from the newest block's difficulty).
pub const LWMA_MAX_ADJUST_FACTOR: u128 = 4;

/// `2^(2^-k)` in Q64.64 for k = 1..=16, i.e. the constants for the
/// binary expansion of `2^f` with `f` in [0, 1). Computed at
/// 60-digit precision with Python's `decimal` module
/// (`int(2**(2**-k) * 2**64)` rounded to nearest) and verified by
/// `pow2_fraction_constants_match_float` below.
const POW2_FRACTION: [u128; 16] = [
    0x16a09e667f3bcc909, // 2^(1/2)
    0x1306fe0a31b7152df, // 2^(1/4)
    0x1172b83c7d517adce, // 2^(1/8)
    0x10b5586cf9890f62a, // 2^(1/16)
    0x1059b0d31585743ae, // 2^(1/32)
    0x102c9a3e778060ee7, // 2^(1/64)
    0x10163da9fb33356d8, // 2^(1/128)
    0x100b1afa5abcbed61, // 2^(1/256)
    0x10058c86da1c09ea2, // 2^(1/512)
    0x1002c605e2e8cec50, // 2^(1/1024)
    0x100162f3904051fa1, // 2^(1/2048)
    0x1000b175effdc76ba, // 2^(1/4096)
    0x100058ba01fb9f96d, // 2^(1/8192)
    0x10002c5cc37da9492, // 2^(1/16384)
    0x1000162e525ee0547, // 2^(1/32768)
    0x10000b17255775c04, // 2^(1/65536)
];

/// Multiply two Q64.64 values, both in [1, 2), and return the
/// Q64.64 product. A plain `a * b >> 64` would overflow u128
/// (both factors are >= 2^64, so their product can reach 2^129),
/// so the integer part is split off first: with `a = S + la` and
/// `b = S + lb` (S = 2^64), `a*b/S = S + la + lb + la*lb/S`, and
/// `la*lb < 2^128` fits in u128.
fn mul_q64(a: u128, b: u128) -> u128 {
    debug_assert!(a >= DIFFICULTY_SCALE && a < 2 * DIFFICULTY_SCALE);
    debug_assert!(b >= DIFFICULTY_SCALE && b < 2 * DIFFICULTY_SCALE);
    let la = a - DIFFICULTY_SCALE;
    let lb = b - DIFFICULTY_SCALE;
    DIFFICULTY_SCALE + la + lb + ((la * lb) >> 64)
}

/// Difficulty of the block *after* the block at `parent_height`
/// with timestamp `parent_timestamp`, by ASERT anchored absolutely
/// at genesis (`genesis_timestamp`, difficulty
/// [`GENESIS_BLOCK_DIFFICULTY`] = 1).
///
/// ```text
/// D = 2 ^ ((parent_height * T - (parent_timestamp - genesis_timestamp)) / halflife)
/// ```
///
/// All timestamps are seconds since the Unix epoch and are supplied
/// by the caller; this function reads no clock. The result is a
/// Q64.64 fixed-point difficulty (see the module docs).
///
/// - Genesis itself (`parent_height == 0` and
///   `parent_timestamp == genesis_timestamp`) gives exactly D = 1.
/// - A chain exactly on target gives D = 1 at every height.
/// - The value depends only on the anchor and on
///   (`parent_height`, `parent_timestamp`): the same inputs always
///   give the same output, so the difficulty cannot drift with
///   history. The previous difficulty is not an input.
///
/// The result saturates at the u128 bounds and is never 0 (the
/// minimum is 1, i.e. difficulty `2^-64`).
pub fn asert_next_difficulty(
    genesis_timestamp: i64,
    parent_height: u64,
    parent_timestamp: i64,
) -> u128 {
    // Seconds of accumulated earliness: positive when blocks have
    // been faster than the 60 s target. i128 so that large heights
    // (u64 * 60) and timestamp differences cannot overflow.
    let delta: i128 = parent_height as i128 * BLOCK_TARGET_SPACING_SECS as i128
        - (parent_timestamp as i128 - genesis_timestamp as i128);
    // Exponent in units of 1/65536 of a halflife, floored (Euclid
    // division keeps the remainder in [0, 65536) for the fractional
    // part even when delta is negative).
    let exponent_16 = delta * 65_536 / ASERT_HALFLIFE_SECS as i128;
    pow2_fixed(exponent_16)
}

/// Hash target for a block difficulty (Phase 12, ADR-083;
/// exact division since ADR-115).
///
/// The DAA produces a Q64.64 difficulty `D` relative to genesis
/// (D = 1 at genesis). A RandomX hash (big-endian, see
/// `sicash_pow::hash_meets_target`) is valid when it is strictly
/// less than the target. The target is the exact division
///
/// ```text
/// target = floor((2^256 - 1) / D_real),  D_real = D / 2^64
/// ```
///
/// i.e. `floor((2^256 - 1) * 2^64 / D)` — every difficulty value
/// maps to its own target, instead of the old power-of-two
/// threshold `2^(256-k)` with `k = floor(log2(D_real))`, under
/// which the effective difficulty doubled when D crossed a power
/// of two and every D in `[2^k, 2^(k+1))` mined at difficulty
/// exactly `2^k`. The new target is always STRICTLY tighter than
/// the old one at the same D (see the test): at exact powers of
/// two it is one less (`(2^256 - 1) / 2^k = 2^(256-k) - 1`),
/// because `(2^256 - 1)` rather than `2^256` is the numerator —
/// the valid-hash count is `target`, and `2^(256-k) - 1` valid
/// hashes is the exact count for difficulty `2^k` under the
/// `(2^256 - 1)` convention (Bitcoin's). The difference from the
/// old rule is at most one part in `2^(256-k)` — negligible in
/// expected solve time — but the quantization steps are gone:
/// a 1% difficulty move now moves the target ~1%, so ASERT's
/// fine adjustments actually bite instead of waiting for the
/// next power of two.
///
/// `D_real <= 1` (D <= 2^64) saturates to the maximum target
/// `[0xFF; 32]` — any hash passes, as at genesis — exactly as
/// before: `(2^256 - 1) / D_real >= 2^256 - 1` there. D = 0 also
/// saturates (it cannot come from ASERT, whose minimum is 1,
/// but this function must not divide by zero).
///
/// This is a CONSENSUS-RULE change (ADR-115): blocks mined
/// under the old rule carry the old target in their header, and
/// a node running this code validates a proposal against the
/// target `pow_target_for_height` computes — so the rule goes
/// live only on a fresh chain (Part J, new chain id), never by
/// upgrading a live chain in place.
pub fn target_from_difficulty(difficulty: u128) -> [u8; 32] {
    if difficulty <= DIFFICULTY_SCALE {
        return [0xFF; 32];
    }
    // Numerator (2^256 - 1) * 2^64 = 2^320 - 2^64: bits 64..319
    // set, bits 0..63 clear — five u64 limbs, little-endian.
    let numerator = [0u64, u64::MAX, u64::MAX, u64::MAX, u64::MAX];
    // The quotient fits in 256 bits exactly because
    // D > 2^64: N / D < N / 2^64 = 2^256 - 1.
    let q = div_u320_by_u128(numerator, difficulty);
    let mut target = [0u8; 32];
    for (i, limb) in q.iter().enumerate() {
        target[24 - 8 * i..32 - 8 * i].copy_from_slice(&limb.to_be_bytes());
    }
    target
}

/// Divide a 320-bit unsigned integer (5 u64 limbs,
/// little-endian) by a 128-bit unsigned integer, returning the
/// 256-bit quotient (4 u64 limbs, little-endian).
///
/// Bit-by-bit long division: 320 steps, each shifting a 192-bit
/// remainder left by one and subtracting the divisor when it
/// fits. Deliberately the obvious algorithm, not Knuth's
/// quotient-digit estimation: this is a consensus-critical
/// function and the obvious algorithm has no estimation edge
/// cases to get wrong. It runs once per block-target computation
/// (~320 steps of u64 ops — nothing against a RandomX hash).
///
/// Caller guarantees `divisor != 0` and the quotient fits in
/// 256 bits. The remainder invariant is `rem < divisor` at the
/// start of each step (proved: `rem' = 2*rem + bit < 2*divisor
/// + 1`, and `rem' == 2*divisor` would need `rem == divisor`,
/// excluded by the invariant — so after subtracting once,
/// `rem < divisor` again), so the remainder stays below
/// `2^129` and fits in the 3-limb buffer.
fn div_u320_by_u128(dividend: [u64; 5], divisor: u128) -> [u64; 4] {
    debug_assert!(divisor != 0);
    let d = [divisor as u64, (divisor >> 64) as u64];
    let mut rem = [0u64; 3];
    let mut quot = [0u64; 4];
    for bit in (0..320).rev() {
        // Shift rem left by 1 and bring in the next dividend bit.
        let incoming = (dividend[bit / 64] >> (bit % 64)) & 1;
        let mut carry = incoming;
        for limb in rem.iter_mut() {
            let next = *limb >> 63;
            *limb = (*limb << 1) | carry;
            carry = next;
        }
        debug_assert!(carry == 0, "remainder must stay below 2^192");
        // rem >= divisor? rem is < 2^129, so its top limb is 0
        // or 1; 1 already exceeds any u128 divisor.
        let ge = rem[2] != 0
            || rem[1] > d[1]
            || (rem[1] == d[1] && rem[0] >= d[0]);
        if ge {
            // rem -= divisor (192-bit minus 128-bit; the
            // borrow, if any, comes out of the top limb).
            let mut borrow: u128 = 0;
            for i in 0..2 {
                let cur = rem[i] as u128;
                let sub = d[i] as u128 + borrow;
                if cur >= sub {
                    rem[i] = (cur - sub) as u64;
                    borrow = 0;
                } else {
                    rem[i] = (cur + (1u128 << 64) - sub) as u64;
                    borrow = 1;
                }
            }
            if borrow == 1 {
                rem[2] -= 1;
            }
            quot[bit / 64] |= 1u64 << (bit % 64);
        }
    }
    quot
}

/// The ONE shared PoW target for a height (Phase 13, contract
/// §4): the target of the block AFTER `parent`, from ASERT
/// anchored at `genesis_timestamp` (the height-0 block's
/// timestamp). The miner (W3) and the proposal validator (W2)
/// MUST both call this function — the engine never invents its
/// own target.
///
/// ```text
/// target_from_difficulty(asert_next_difficulty(
///     genesis_timestamp, parent.height, parent.timestamp))
/// ```
///
/// Height-0 rule: the height-0 block always uses the maximum
/// target `[0xFF; 32]`. No special case is needed inside this
/// helper: ASERT applies from height 1 (parent = the height-0
/// block), and ASERT with parent_height 0 gives D = 1, which
/// maps to the maximum target anyway.
///
/// ASERT is the primary DAA. The LWMA fallback trigger is
/// UNDECIDED: leave the trigger as this HOOK comment where the
/// target is chosen — do NOT implement switching (Phase 13
/// contract §4). D = 1 floor: keep no-floor behaviour
/// (ADR-084). Seed epoch 2,048: keep PROVISIONAL (ADR-087).
/// Exact-division target: IMPLEMENTED (ADR-115) —
/// `target_from_difficulty` divides exactly; the power-of-two
/// form of ADR-083 is superseded.
pub fn pow_target_for_height(genesis_timestamp: i64, parent: &BlockHeader) -> [u8; 32] {
    // HOOK (Phase 13 contract §4): the LWMA fallback trigger is
    // undecided — ASERT is the primary DAA and no switching is
    // implemented here. When the trigger is decided, the
    // fallback branch goes here.
    target_from_difficulty(asert_next_difficulty(
        genesis_timestamp,
        parent.height,
        parent.timestamp as i64,
    ))
}

/// `2^(e / 65536)` in Q64.64, for any integer `e` (positive,
/// negative, or zero). The whole part shifts the result; the
/// fractional part (16 bits) is evaluated by binary expansion
/// against [`POW2_FRACTION`]. Saturates at `u128::MAX` for very
/// large `e` and at 1 for very negative `e`.
fn pow2_fixed(exponent_16: i128) -> u128 {
    let whole = exponent_16.div_euclid(65_536);
    let frac = exponent_16.rem_euclid(65_536) as u16;
    // Fractional part: product of 2^(2^-k) for each set bit of
    // frac, where bit 15 is 2^-1, bit 14 is 2^-2, ..., bit 0 is
    // 2^-16. Each multiply is Q64.64 x Q64.64 -> Q64.64 (see
    // mul_q64: a plain u128 multiply would overflow, since both
    // factors are >= 2^64).
    let mut result = DIFFICULTY_SCALE;
    for k in 0..16 {
        if frac & (1u16 << (15 - k)) != 0 {
            result = mul_q64(result, POW2_FRACTION[k]);
        }
    }
    // Whole part: shift left/right, saturating at the bounds.
    if whole >= 0 {
        let shift = whole as u128;
        if shift >= 128 {
            u128::MAX
        } else {
            result.checked_shl(shift as u32).unwrap_or(u128::MAX)
        }
    } else {
        let shift = (-whole) as u128;
        if shift >= 128 {
            1
        } else {
            (result >> shift as u32).max(1)
        }
    }
}

/// Median time past of a chain whose block timestamps are given
/// oldest-first: the median of the last [`MTP_WINDOW`] timestamps
/// (Bitcoin rule: last 11 blocks). With fewer than 11 timestamps
/// the median of all available is used. Returns `None` for an
/// empty slice.
///
/// For an even count the lower of the two middle values is taken
/// (a deterministic choice; MTP is only ever used on the odd
/// window of 11 in practice).
pub fn median_time_past(timestamps: &[i64]) -> Option<i64> {
    if timestamps.is_empty() {
        return None;
    }
    let start = timestamps.len().saturating_sub(MTP_WINDOW);
    let mut window = timestamps[start..].to_vec();
    window.sort_unstable();
    let mid = (window.len() - 1) / 2;
    Some(window[mid])
}

/// One block of history for the LWMA fallback: the block's
/// **median-time-past** timestamp (see [`median_time_past`]) and
/// its block difficulty in Q64.64 (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LwmaBlock {
    /// Median time past of this block, seconds since Unix epoch.
    pub mtp_timestamp: i64,
    /// Block difficulty of this block (Q64.64, relative to genesis).
    pub difficulty: u128,
}

/// Difficulty of the next block by the LWMA-MTP fallback, from the
/// last [`LWMA_WINDOW`] blocks (oldest first). Each entry's
/// timestamp must already be the block's median time past — use
/// [`median_time_past`] to compute it.
///
/// ```text
/// ST_i  = clamp(MTP_i - MTP_{i-1}, 1, 6 * T)
/// LWMA  = sum(ST_i * i) / sum(i),  i = 1..=M-1 (newest pair heaviest)
/// D_avg = sum(D_i * i) / sum(i)
/// D_new = D_avg * T / LWMA, clamped to 4x of the newest difficulty
/// ```
///
/// where M is the number of blocks in the window (at most
/// [`LWMA_WINDOW`): M blocks give M-1 solve times, so the weights
/// run 1..=M-1 and sum(i) = M*(M-1)/2.
///
/// Returns `None` when fewer than 2 blocks are supplied (no solve
/// time exists). With 2..N blocks the available history is used,
/// weighted the same way. The result is a Q64.64 difficulty and is
/// never 0.
pub fn lwma_next_difficulty(blocks: &[LwmaBlock]) -> Option<u128> {
    if blocks.len() < 2 {
        return None;
    }
    // Use at most the last LWMA_WINDOW blocks.
    let start = blocks.len().saturating_sub(LWMA_WINDOW);
    let window = &blocks[start..];
    // Solve times: window[i] - window[i-1], i = 1..M, clamped to
    // [1, 6*T]. Weight of solve time i is i (newest pair is
    // heaviest, weight M-1). LWMA = sum(ST_i * i) / sum(i);
    // sum(i) over i = 1..=M-1 is M*(M-1)/2.
    let n = window.len() as u128;
    let weight_sum = n * (n - 1) / 2;
    let mut weighted_solve_time: u128 = 0;
    let mut weighted_difficulty: u128 = 0;
    for (i, pair) in window.windows(2).enumerate() {
        let weight = (i + 1) as u128;
        let raw_st = pair[1].mtp_timestamp as i128 - pair[0].mtp_timestamp as i128;
        let st = raw_st.clamp(
            1,
            LWMA_MAX_SOLVE_TIME_FACTOR as i128 * BLOCK_TARGET_SPACING_SECS as i128,
        ) as u128;
        weighted_solve_time += st * weight;
        // Difficulty weighted with the same linear weights; D_i is
        // the difficulty of the *later* block of the pair (the one
        // whose solve time this is).
        weighted_difficulty += pair[1].difficulty * weight;
    }
    // The newest block's difficulty enters with weight M-1 via
    // the last pair; the oldest block's difficulty has no solve
    // time and is not counted — its weight would be 1 of
    // M*(M-1)/2, so dropping it is negligible and keeps the two
    // averages aligned on the same (solve-time, difficulty) pairs.
    let lwma = weighted_solve_time / weight_sum;
    let d_avg = weighted_difficulty / weight_sum;
    if lwma == 0 {
        return None; // Unreachable: ST_i >= 1 forces LWMA >= 1.
    }
    // D_new = D_avg * T / LWMA, in Q64.64 (u128 has ample headroom:
    // D_avg <= u128::MAX / 60 before this multiply overflows only
    // if D_avg is within 60x of the maximum, which cannot happen
    // for difficulties produced by this module — but clamp anyway).
    let mut next = d_avg
        .saturating_mul(BLOCK_TARGET_SPACING_SECS as u128)
        .checked_div(lwma)
        .unwrap_or(u128::MAX);
    // Per-block clamp: at most 4x up or down from the newest
    // block's difficulty.
    let newest = window[window.len() - 1].difficulty;
    let max_up = newest.saturating_mul(LWMA_MAX_ADJUST_FACTOR);
    let min_down = (newest / LWMA_MAX_ADJUST_FACTOR).max(1);
    if next > max_up {
        next = max_up;
    }
    if next < min_down {
        next = min_down;
    }
    Some(next.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed-point difficulty as an f64, for approximate
    /// comparisons in tests only.
    fn to_f64(d: u128) -> f64 {
        d as f64 / DIFFICULTY_SCALE as f64
    }

    fn assert_approx(actual: u128, expected: f64, tol: f64) {
        let got = to_f64(actual);
        assert!(
            (got - expected).abs() <= tol,
            "expected ~{expected}, got {got} (raw {actual})"
        );
    }

    #[test]
    fn genesis_difficulty_is_one() {
        assert_eq!(GENESIS_BLOCK_DIFFICULTY, DIFFICULTY_SCALE);
        assert_eq!(to_f64(GENESIS_BLOCK_DIFFICULTY), 1.0);
        // The block after genesis has difficulty exactly 1.
        assert_eq!(
            asert_next_difficulty(1_000_000, 0, 1_000_000),
            DIFFICULTY_SCALE
        );
    }

    #[test]
    fn asert_stays_at_one_on_target() {
        let genesis = 1_700_000_000i64;
        // 100 blocks, every one exactly 60 s after the last.
        for n in 0..=100u64 {
            let t = genesis + n as i64 * BLOCK_TARGET_SPACING_SECS;
            assert_eq!(
                asert_next_difficulty(genesis, n, t),
                DIFFICULTY_SCALE,
                "on-target chain must stay at D=1 at height {n}"
            );
        }
    }

    #[test]
    fn asert_rises_after_fast_blocks() {
        let genesis = 1_700_000_000i64;
        // 60 blocks at 30 s spacing (half the target): half a
        // halflife of earliness per... total earliness
        // 60*60 - 60*30 = 1800 s = 1.5 halflives -> D = 2^1.5.
        let d = asert_next_difficulty(genesis, 60, genesis + 60 * 30);
        assert_approx(d, 2.8284271247461903, 1e-9);
        assert!(d > 2 * DIFFICULTY_SCALE, "fast blocks must raise D above 2");
        // Monotone: the faster the blocks, the higher D.
        let faster = asert_next_difficulty(genesis, 60, genesis + 60 * 10);
        let slower = asert_next_difficulty(genesis, 60, genesis + 60 * 50);
        assert!(faster > d);
        assert!(d > slower);
        assert!(slower > DIFFICULTY_SCALE);
    }

    #[test]
    fn asert_falls_after_slow_blocks() {
        let genesis = 1_700_000_000i64;
        // 60 blocks at 120 s spacing: lateness 60*120 - 60*60 =
        // 3600 s = 3 halflives -> D = 2^-3 = 0.125 exactly.
        let d = asert_next_difficulty(genesis, 60, genesis + 60 * 120);
        assert_eq!(d, DIFFICULTY_SCALE / 8);
        assert_approx(d, 0.125, 1e-12);
        // Monotone: the slower the blocks, the lower D.
        let slower = asert_next_difficulty(genesis, 60, genesis + 60 * 300);
        assert!(slower < d);
        assert!(slower > 0, "difficulty never reaches 0");
    }

    #[test]
    fn asert_anchor_is_absolute_no_drift() {
        let genesis = 1_700_000_000i64;
        // Two different histories arriving at the same
        // (height, time) must give the same difficulty.
        // History A: 30 blocks at 30 s, then 30 at 90 s.
        //   total time = 30*30 + 30*90 = 3600 s = 60 * 60.
        let a = asert_next_difficulty(genesis, 60, genesis + 3600);
        // History B: 60 blocks exactly on target.
        let b = asert_next_difficulty(genesis, 60, genesis + 60 * 60);
        assert_eq!(a, b);
        assert_eq!(a, DIFFICULTY_SCALE, "both histories are on-target in total");
        // Same inputs twice give the same output, regardless of
        // any earlier calls (the function holds no state).
        let again = asert_next_difficulty(genesis, 60, genesis + 3600);
        assert_eq!(a, again);
        // A burst then a stall cancels out exactly: 20 blocks at
        // 0 s spacing (impossible in practice, but the formula
        // only sees totals) then 40 at 90 s: total 3600 s.
        let c = asert_next_difficulty(genesis, 60, genesis + 40 * 90);
        assert_eq!(c, DIFFICULTY_SCALE);
    }

    #[test]
    fn asert_exact_powers_of_two() {
        let genesis = 0i64;
        // Exactly one halflife of earliness: 20 blocks at 0 s
        // spacing after genesis... use height 20, time = genesis:
        // delta = 20*60 - 0 = 1200 = 1 halflife -> D = 2.
        assert_eq!(
            asert_next_difficulty(genesis, 20, genesis),
            2 * DIFFICULTY_SCALE
        );
        // Exactly one halflife of lateness: height 0 is genesis;
        // height 20 at time 2400: delta = 1200 - 2400 = -1200.
        assert_eq!(
            asert_next_difficulty(genesis, 20, genesis + 2400),
            DIFFICULTY_SCALE / 2
        );
    }

    #[test]
    fn pow2_fraction_constants_match_float() {
        // Each table entry must equal 2^(2^-k) in Q64.64 to within
        // a few ulps (the table was computed at 60-digit precision).
        for (k, &c) in POW2_FRACTION.iter().enumerate() {
            let expected = 2f64.powf(2f64.powi(-((k + 1) as i32)));
            let got = c as f64 / DIFFICULTY_SCALE as f64;
            assert!(
                (got - expected).abs() < 1e-15,
                "2^(2^-{}) table entry off: got {got}, want {expected}",
                k + 1
            );
        }
        // pow2_fixed agrees with f64 2^x across a range.
        for e16 in [
            -65536i128, -32768, -1000, -1, 0, 1, 1000, 32768, 65536, 98304,
        ] {
            let got = to_f64(pow2_fixed(e16));
            let expected = 2f64.powf(e16 as f64 / 65536.0);
            assert!(
                (got - expected).abs() / expected < 1e-4,
                "2^({e16}/65536): got {got}, want {expected}"
            );
        }
    }

    #[test]
    fn median_time_past_uses_last_eleven() {
        // Median of 1..=11 is 6.
        let ts: Vec<i64> = (1..=11).collect();
        assert_eq!(median_time_past(&ts), Some(6));
        // With more than 11, only the last 11 count: median of
        // 10..=20 is 15.
        let ts: Vec<i64> = (1..=20).collect();
        assert_eq!(median_time_past(&ts), Some(15));
        // Fewer than 11: median of what is there.
        assert_eq!(median_time_past(&[10, 20, 30]), Some(20));
        assert_eq!(median_time_past(&[42]), Some(42));
        assert_eq!(median_time_past(&[]), None);
        // Unsorted input: the median is order-independent.
        assert_eq!(median_time_past(&[30, 10, 20]), Some(20));
    }

    #[test]
    fn lwma_rises_after_fast_blocks() {
        // 60 blocks at 30 s MTP spacing, all difficulty 1:
        // LWMA = 30, D_new = 1 * 60/30 = 2.
        let blocks: Vec<LwmaBlock> = (0..=60)
            .map(|i| LwmaBlock {
                mtp_timestamp: i * 30,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        assert_eq!(lwma_next_difficulty(&blocks), Some(2 * DIFFICULTY_SCALE));
    }

    #[test]
    fn lwma_falls_after_slow_blocks() {
        // 60 blocks at 120 s MTP spacing, all difficulty 1:
        // LWMA = 120, D_new = 1 * 60/120 = 0.5.
        let blocks: Vec<LwmaBlock> = (0..=60)
            .map(|i| LwmaBlock {
                mtp_timestamp: i * 120,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        assert_eq!(lwma_next_difficulty(&blocks), Some(DIFFICULTY_SCALE / 2));
    }

    #[test]
    fn lwma_stays_at_one_on_target() {
        let blocks: Vec<LwmaBlock> = (0..=60)
            .map(|i| LwmaBlock {
                mtp_timestamp: i * 60,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        assert_eq!(lwma_next_difficulty(&blocks), Some(DIFFICULTY_SCALE));
    }

    #[test]
    fn lwma_clamps_solve_times_and_per_block_move() {
        // Absurd solve times (1 s spacing): raw LWMA would be 1
        // and D would jump 60x; the 4x per-block clamp binds.
        let blocks: Vec<LwmaBlock> = (0..=60)
            .map(|i| LwmaBlock {
                mtp_timestamp: i,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        assert_eq!(
            lwma_next_difficulty(&blocks),
            Some(4 * DIFFICULTY_SCALE),
            "1 s solve times must not move D more than 4x in one step"
        );
        // Timestamp going backwards (timewarp attempt): solve time
        // clamps to 1 s, so it cannot drag D down; the clamp still
        // binds at 4x up.
        let mut warped: Vec<LwmaBlock> = (0..=30)
            .map(|i| LwmaBlock {
                mtp_timestamp: i * 60,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        warped.extend((31..=60).map(|i| LwmaBlock {
            mtp_timestamp: 30 * 60 - (i - 30) * 60,
            difficulty: DIFFICULTY_SCALE,
        }));
        let d = lwma_next_difficulty(&warped).unwrap();
        assert!(
            d > DIFFICULTY_SCALE,
            "backwards timestamps must not lower D"
        );
        assert!(d <= 4 * DIFFICULTY_SCALE);
    }

    #[test]
    fn lwma_needs_at_least_two_blocks() {
        assert_eq!(lwma_next_difficulty(&[]), None);
        assert_eq!(
            lwma_next_difficulty(&[LwmaBlock {
                mtp_timestamp: 0,
                difficulty: DIFFICULTY_SCALE
            }]),
            None
        );
        // Two blocks are enough: one 30 s solve time -> D = 2.
        let blocks = [
            LwmaBlock {
                mtp_timestamp: 0,
                difficulty: DIFFICULTY_SCALE,
            },
            LwmaBlock {
                mtp_timestamp: 30,
                difficulty: DIFFICULTY_SCALE,
            },
        ];
        assert_eq!(lwma_next_difficulty(&blocks), Some(2 * DIFFICULTY_SCALE));
    }

    #[test]
    fn lwma_uses_only_the_last_sixty_blocks() {
        // 120 blocks: first 60 at 120 s spacing, last 60 at 30 s.
        // Only the last 60 solve times (30 s) may matter: the
        // window is the newest 60 blocks -> D_new = 2.
        let mut blocks: Vec<LwmaBlock> = (0..=60)
            .map(|i| LwmaBlock {
                mtp_timestamp: i * 120,
                difficulty: DIFFICULTY_SCALE,
            })
            .collect();
        let base = 60 * 120;
        blocks.extend((1..=60).map(|i| LwmaBlock {
            mtp_timestamp: base + i * 30,
            difficulty: DIFFICULTY_SCALE,
        }));
        assert_eq!(lwma_next_difficulty(&blocks), Some(2 * DIFFICULTY_SCALE));
    }

    /// Parse a 64-hex-digit target into bytes (test helper).
    fn target_hex(s: &str) -> [u8; 32] {
        assert_eq!(s.len(), 64);
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    #[test]
    fn target_from_difficulty_is_the_exact_division_target() {
        // ADR-115: target = floor((2^256 - 1) / D_real), with
        // D_real = D / 2^64. Every vector below was computed
        // with Python big ints
        // (`((1 << 256) - 1) * (1 << 64) // D`); each pins the
        // division exactly, including the adversarial shapes
        // (D = 2^64 + 1, D = u128::MAX, fractional D).
        // D_real <= 1 saturates to the maximum target, as before.
        assert_eq!(target_from_difficulty(DIFFICULTY_SCALE), [0xFF; 32]);
        assert_eq!(target_from_difficulty(DIFFICULTY_SCALE / 2), [0xFF; 32]);
        assert_eq!(target_from_difficulty(1), [0xFF; 32]);
        assert_eq!(target_from_difficulty(0), [0xFF; 32]);
        // D just above 1: the division result, not the old
        // power-of-two step (the old code gave 2^255 here).
        assert_eq!(
            target_from_difficulty(DIFFICULTY_SCALE + 1),
            target_hex("ffffffffffffffff0000000000000000ffffffffffffffff0000000000000000")
        );
        // D_real = 1.5: (2^256 - 1) / 1.5 = 0xAAAA...AA.
        assert_eq!(
            target_from_difficulty(DIFFICULTY_SCALE + DIFFICULTY_SCALE / 2),
            target_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        // D_real = 2: one less than the old 2^255 threshold.
        assert_eq!(
            target_from_difficulty(2 * DIFFICULTY_SCALE),
            target_hex("7fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff")
        );
        // D_real = 3: (2^256 - 1) / 3 = 0x5555...55.
        assert_eq!(
            target_from_difficulty(3 * DIFFICULTY_SCALE),
            target_hex("5555555555555555555555555555555555555555555555555555555555555555")
        );
        // D_real = 4: one less than the old 2^254 threshold.
        assert_eq!(
            target_from_difficulty(4 * DIFFICULTY_SCALE),
            target_hex("3fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff")
        );
        // D_real = 3.5: (2^256 - 1) / 3.5 = 0x4924...24.
        assert_eq!(
            target_from_difficulty(7 * DIFFICULTY_SCALE / 2),
            target_hex("4924924924924924924924924924924924924924924924924924924924924924")
        );
        // D_real = 64.
        assert_eq!(
            target_from_difficulty(64 * DIFFICULTY_SCALE),
            target_hex("03ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff")
        );
        // D_real = 1000.
        assert_eq!(
            target_from_difficulty(1000 * DIFFICULTY_SCALE),
            target_hex("004189374bc6a7ef9db22d0e5604189374bc6a7ef9db22d0e5604189374bc6a7")
        );
        // D = u128::MAX: the smallest possible target.
        assert_eq!(
            target_from_difficulty(u128::MAX),
            target_hex("0000000000000001000000000000000000000000000000010000000000000000")
        );
        // D = 2^127.
        assert_eq!(
            target_from_difficulty(1u128 << 127),
            target_hex("0000000000000001ffffffffffffffffffffffffffffffffffffffffffffffff")
        );
        // D = 1.5 * 2^64 + 12345 (fractional part, odd shape).
        assert_eq!(
            target_from_difficulty(DIFFICULTY_SCALE + (1u128 << 63) + 12345),
            target_hex("aaaaaaaaaaaa953c0000000002b103c2aaaaaa5423ebc670000addafdcdd3608")
        );
        // A large non-power D with a fractional part.
        assert_eq!(
            target_from_difficulty(123456789012345678901234567890u128),
            target_hex("00000000a4499adcddbe63206b126ccfbf71496d74787033f9a3432e381d4454")
        );
        // D_real just below 4 (D = 4*2^64 - 1): NOT the same
        // target as D = 2 — the old quantization step is gone.
        assert_ne!(
            target_from_difficulty(4 * DIFFICULTY_SCALE - 1),
            target_from_difficulty(2 * DIFFICULTY_SCALE),
            "a 1-ulp difficulty move below 4 must move the target"
        );
        // Monotone: a larger difficulty never gives a looser target.
        let mut prev = [0xFF; 32];
        for d in [2, 3, 4, 8, 16, 256, 65_536] {
            let t = target_from_difficulty(d * DIFFICULTY_SCALE);
            assert!(t < prev, "target must tighten strictly at D_real = {d}");
            prev = t;
        }
        // The new target is always STRICTLY tighter than the old
        // power-of-two threshold at the same D (the old rule
        // over-counted valid hashes by up to ~2x within a step).
        for d in [2, 3, 5, 10, 100, 1 << 36, 1 << 63] {
            let new = target_from_difficulty(d * DIFFICULTY_SCALE);
            let k = 127i32 - (d * DIFFICULTY_SCALE).leading_zeros() as i32 - 64;
            let mut old = [0u8; 32];
            let bit = 256 - k as usize;
            old[31 - (bit / 8)] = 1u8 << (bit % 8);
            assert!(new < old, "new target must be tighter than old at D_real = {d}");
        }
    }

    #[test]
    fn div_u320_by_u128_is_exact() {
        // Direct unit test of the division helper behind
        // `target_from_difficulty`: small hand-computable cases
        // plus the full-width numerator at the saturation edge.
        // 2^320 - 2^64 divided by 2^64 is exactly 2^256 - 1.
        let n = [0u64, u64::MAX, u64::MAX, u64::MAX, u64::MAX];
        assert_eq!(
            div_u320_by_u128(n, 1u128 << 64),
            [u64::MAX, u64::MAX, u64::MAX, u64::MAX]
        );
        // Divided by 2^65: (2^256 - 1) / 2 = 2^255 - 1.
        assert_eq!(
            div_u320_by_u128(n, 1u128 << 65),
            [u64::MAX, u64::MAX, u64::MAX, (1u64 << 63) - 1]
        );
        // A small dividend: 1000 * 2^64 / (3 * 2^64) = 333.
        let mut small = [0u64; 5];
        small[1] = 1000;
        assert_eq!(div_u320_by_u128(small, 3u128 << 64), [333, 0, 0, 0]);
        // Divisor 1: quotient is the dividend itself (fits: the
        // top limb is 0, so the 320-bit value is < 2^256).
        let mut fits = [0u64; 5];
        fits[0] = 12345;
        fits[3] = 7;
        assert_eq!(
            div_u320_by_u128(fits, 1),
            [12345, 0, 0, 7]
        );
    }

    #[test]
    fn pow_target_for_height_is_the_shared_asert_target() {
        // Phase 13 (contract §4): the ONE shared DAA function —
        // the miner and the proposal validator must agree, so
        // both call this, never a local copy of the formula.
        use crate::types::{Address, BlockHeader, Hash, DEV_CHAIN_ID, PROTOCOL_VERSION};
        let parent = |height: u64, timestamp: i64| BlockHeader {
            protocol_version: PROTOCOL_VERSION,
            chain_id: DEV_CHAIN_ID,
            height,
            prev_hash: Hash::zero(),
            tx_root: Hash::zero(),
            state_root: Hash::zero(),
            timestamp: timestamp as u64,
            proposer: Address([0x09; 32]),
            proposer_pubkey: [0xAB; 32],
            nonce: 0,
            target: [0xFF; 32],
        };
        let genesis = 1_700_000_000i64;
        // Height-0 rule: the block after genesis (parent =
        // height 0, on target) uses the maximum target — ASERT
        // with parent_height 0 gives D = 1, so no special case.
        assert_eq!(
            pow_target_for_height(genesis, &parent(0, genesis)),
            [0xFF; 32]
        );
        // On-target chain at any height: D = 1, max target.
        assert_eq!(
            pow_target_for_height(genesis, &parent(100, genesis + 100 * 60)),
            [0xFF; 32]
        );
        // Fast chain: the target tightens, exactly as ASERT +
        // the exact-division target say — one definition, so this
        // equality pins the sharing, not just the shape.
        let fast = parent(60, genesis + 60 * 30);
        assert_eq!(
            pow_target_for_height(genesis, &fast),
            target_from_difficulty(asert_next_difficulty(genesis, 60, genesis + 60 * 30))
        );
        assert_ne!(pow_target_for_height(genesis, &fast), [0xFF; 32]);
        // Slow chain: D falls below 1, target stays max.
        let slow = parent(60, genesis + 60 * 120);
        assert_eq!(pow_target_for_height(genesis, &slow), [0xFF; 32]);
    }
}
