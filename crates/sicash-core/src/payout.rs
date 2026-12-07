//! Payout rules: what is bonded vs spendable, when it settles,
//! and when burn applies (Phase 12).
//!
//! Two layers, with different payout paths — do not conflate them:
//!
//! 1. **PoW block rewards** (ADR-064): a block reward is credited
//!    to the miner's **bonded** stake, never to the spendable
//!    balance. A miner becomes an active validator when bonded
//!    stake reaches [`MINIMUM_BOND`]. Explicit bonds (the Phase 10
//!    `TxBody::Bond` path, `State::bond`) add to the same bonded
//!    total, so both auto-bonded rewards and explicit bonds count
//!    toward the PoS-transition stake threshold
//!    [`TRANSITION_STAKE_THRESHOLD`] (S).
//! 2. **Point rewards** (ADR-066/ADR-076): points earned in epoch
//!    `e` settle to the **spendable** balance at epoch `e + 3`
//!    (dispute window 2 + 1, the same rule the economics simulator
//!    runs: `run_sim` pays epoch `e` at `e + DISPUTE_WINDOW_EPOCHS
//!    + 1`). The verifier share is 0% (ADR-077): there is no
//!    verifier payment path, the solver pool is the whole pool.
//!
//! Burn (ADR-073) is a flat [`BURN_PER_SOLUTION`] per solution
//! submitted, charged through [`crate::state::BurnCategory::Mining`] and capped
//! by the miner's spendable balance — a miner can never be charged
//! more than they hold (the simulator's cap rule: solutions in an
//! epoch are capped by `balance / burn`). Burn is suspended for
//! the first [`BURN_SUSPENSION_EPOCHS`] epochs (ADR-066: N =
//! dispute window 2 + 2 = 4, epochs 0–3) and effective from
//! epoch 4.
//!
//! This module is pure arithmetic over values passed in as
//! arguments. It does **not** mutate [`State`]: there is no mint
//! function and no settled-rewards ledger in `State` yet (see the
//! `MISSING STATE` notes on the functions below and the Phase 12
//! payout statement). Wiring these rules into a state transition
//! is the state owner's job; these functions are the rules that
//! transition must implement.

use crate::types::Amount;
use crate::vcr::DISPUTE_WINDOW_EPOCHS;

/// Minimum bonded stake at which a miner becomes an active
/// validator (ADR-064/ADR-080): 1,000.
pub const MINIMUM_BOND: u128 = 1_000;

/// PoW block reward (ADR-089, Boss decision 2026-11-30): 5
/// SICASH per block, credited to the miner's bonded stake
/// (`State::credit_block_reward`), taken from the daily pool,
/// PoW phase only — it stops at the PoS transition
/// (`State::block_reward_for_height` returns 0 after it).
/// Per epoch (1,440 blocks): 7,200 to miners + 7,184 to points
/// = 14,384. Total PoW issuance is bounded at 5 × 43,200 =
/// 216,000 (the transition fires by height H at the latest).
/// No halving interaction: PoW ends before epoch 730.
pub const POW_BLOCK_REWARD: u64 = 5;

/// PoS-transition stake threshold S (ADR-080): 100,000 total
/// bonded stake. Measured on total bonded stake across all
/// validators (`State::total_bonded_stake()`): auto-bonded block
/// rewards and explicit bonds both count.
pub const TRANSITION_STAKE_THRESHOLD: u128 = 100_000;

/// PoS-transition fallback height H (ADR-080): 43,200 blocks
/// (30 days at the 60 s block target). Whichever of S or H comes
/// first triggers the transition (ADR-063).
pub const TRANSITION_HEIGHT: u64 = 43_200;

/// Initial validator-set cap (ADR-080): 100 validators.
pub const MAX_VALIDATORS: u32 = 100;

/// Mining burn per solution submitted (ADR-073): a flat 500, not
/// a percentage of the pool. Charged per solution through
/// [`crate::state::BurnCategory::Mining`].
pub const BURN_PER_SOLUTION: u64 = 500;

/// Epochs at the start of the chain with the burn suspended
/// (ADR-066): the first 4 epochs (0–3). Derived rule, not a magic
/// number: N = dispute window (2) + 2. Burn is effective from
/// epoch [`BURN_SUSPENSION_EPOCHS`].
pub const BURN_SUSPENSION_EPOCHS: u64 = DISPUTE_WINDOW_EPOCHS + 2;

/// Delay from the epoch points are earned to the epoch they
/// settle (ADR-066/ADR-076): dispute window (2) + 1 = 3 epochs.
/// Points earned in epoch `e` settle at epoch `e + 3`.
pub const SETTLEMENT_DELAY_EPOCHS: u64 = DISPUTE_WINDOW_EPOCHS + 1;

/// Blocks per epoch (ADR-068): 1,440 blocks = 1 day at the 60 s
/// block target.
pub const BLOCKS_PER_EPOCH: u64 = 1_440;

/// Block target in seconds (ADR-062): 60 s.
pub const BLOCK_TARGET_SECONDS: u64 = 60;

/// Initial epoch reward pool (ADR-071): 14,384 per day (per
/// epoch). Halves every [`HALVING_INTERVAL_EPOCHS`] epochs.
pub const INITIAL_DAILY_POOL: u64 = 14_384;

/// Halving interval in epochs (ADR-070): 730 epochs = 2 years.
pub const HALVING_INTERVAL_EPOCHS: u64 = 730;

/// Supply cap (ADR-071): 21,000,000. The cap is an asymptote:
/// integer halving (floor, the Bitcoin rule) makes the true total
/// 20,996,990 over 14 eras, under the cap.
pub const SUPPLY_CAP: u64 = 21_000_000;

/// Verifier share of the epoch pool, in basis points (ADR-077):
/// 0. Verifiers are not paid separately; verification is cheap
/// (~1 ms) and consensus already requires it. The solver pool is
/// the whole pool.
pub const VERIFIER_SHARE_BPS: u64 = 0;

/// Payout failures. Checked arithmetic only: overflow is an
/// error, never a wrap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayoutError {
    /// Checked addition of a reward to bonded stake overflowed.
    AmountOverflow,
}

impl std::fmt::Display for PayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PayoutError::AmountOverflow => write!(f, "amount overflow"),
        }
    }
}

impl std::error::Error for PayoutError {}

/// The result of crediting one PoW block reward to bonded stake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockRewardCredit {
    /// The block reward credited (bonded, never spendable).
    pub reward: Amount,
    /// Bonded stake before this credit.
    pub bonded_before: Amount,
    /// Bonded stake after this credit.
    pub bonded_after: Amount,
    /// True when this credit moved the miner across the minimum
    /// bond: bonded was below [`MINIMUM_BOND`] and now reaches
    /// it. False when the miner was already a validator, and
    /// false when the credit still leaves them below the bond.
    pub became_validator: bool,
}

/// The result of charging mining burn for solutions submitted in
/// one epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BurnCharge {
    /// Burn due for the solutions submitted: 0 while burn is
    /// suspended, otherwise `solutions_submitted * BURN_PER_SOLUTION`.
    pub due: Amount,
    /// Burn actually charged: `due` capped by the spendable
    /// balance. Never more than the balance.
    pub charged: Amount,
    /// Solutions submitted this epoch.
    pub solutions_submitted: u64,
    /// Solutions the charged burn pays for
    /// (`charged / BURN_PER_SOLUTION`). When the balance caps the
    /// charge, this is fewer than `solutions_submitted`: the
    /// unpaid solutions are not burn-covered.
    pub solutions_paid: u64,
    /// True when the balance capped the charge (`charged < due`).
    pub capped: bool,
}

/// True when `bonded_stake` reaches the minimum bond: the address
/// is an active validator. Voting power is bonded stake only.
pub fn is_active_validator(bonded_stake: u128) -> bool {
    bonded_stake >= MINIMUM_BOND
}

/// Credit a PoW block reward to bonded stake (ADR-064).
///
/// The reward is added to `bonded_before` and **never** to the
/// spendable balance. `became_validator` reports the crossing of
/// the minimum bond, so the caller can record the activation
/// epoch without re-deriving it.
///
/// MISSING STATE: there is no mint/issuance function in `State`
/// and no per-address record of block rewards credited, so this
/// pure function cannot itself move a balance. The state transition
/// that issues a block reward must call this rule and apply
/// `bonded_after` to the miner's `ValidatorRecord` (creating the
/// record on a first credit, as `State::bond` does for explicit
/// bonds).
pub fn credit_block_reward(
    bonded_before: u128,
    reward: u128,
) -> Result<BlockRewardCredit, PayoutError> {
    let bonded_after = bonded_before
        .checked_add(reward)
        .ok_or(PayoutError::AmountOverflow)?;
    Ok(BlockRewardCredit {
        reward: Amount(reward),
        bonded_before: Amount(bonded_before),
        bonded_after: Amount(bonded_after),
        became_validator: bonded_before < MINIMUM_BOND && bonded_after >= MINIMUM_BOND,
    })
}

/// True when total bonded stake reaches the PoS-transition
/// threshold S. The argument is the chain-wide total
/// (`State::total_bonded_stake()`): auto-bonded block rewards and
/// explicit bonds both count, because both are bonded stake.
pub fn transition_threshold_reached(total_bonded_stake: u128) -> bool {
    total_bonded_stake >= TRANSITION_STAKE_THRESHOLD
}

/// True when the chain reaches the PoS-transition fallback height
/// H (ADR-063/ADR-080).
pub fn transition_height_reached(height: u64) -> bool {
    height >= TRANSITION_HEIGHT
}

/// True when the PoS transition triggers: threshold S or height H,
/// whichever comes first (ADR-063).
pub fn transition_triggered(total_bonded_stake: u128, height: u64) -> bool {
    transition_threshold_reached(total_bonded_stake) || transition_height_reached(height)
}

/// The epoch in which points earned in `earned_epoch` settle:
/// `e + 3` (ADR-066/ADR-076). Same rule as the simulator
/// (`run_sim` settles epoch `e` at `e + DISPUTE_WINDOW_EPOCHS +
/// 1`) and the same `+ 1` as the dispute-window close in
/// `State::apply_vcr_op`: a claim is disputable while
/// `current_epoch <= verified_epoch + DISPUTE_WINDOW_EPOCHS`, so
/// it is final — and payable — from `e + 3`.
pub fn settlement_epoch(earned_epoch: u64) -> u64 {
    earned_epoch.saturating_add(SETTLEMENT_DELAY_EPOCHS)
}

/// True when points earned in `earned_epoch` have settled by
/// `current_epoch` (settlement epoch reached).
pub fn is_settled(earned_epoch: u64, current_epoch: u64) -> bool {
    current_epoch >= settlement_epoch(earned_epoch)
}

/// True when mining burn is suspended in `epoch`: epochs 0–3
/// (ADR-066). The first miner can earn with a zero balance.
pub fn burn_suspended(epoch: u64) -> bool {
    epoch < BURN_SUSPENSION_EPOCHS
}

/// Burn due for `solutions` solutions submitted in `epoch`: 0
/// while burn is suspended, otherwise the flat
/// [`BURN_PER_SOLUTION`] per solution. Saturating: an absurd
/// solution count never wraps.
pub fn burn_due_for_solutions(epoch: u64, solutions: u64) -> Amount {
    if burn_suspended(epoch) {
        return Amount::ZERO;
    }
    Amount((solutions as u128).saturating_mul(BURN_PER_SOLUTION as u128))
}

/// Most solutions a miner with `balance` spendable can submit in
/// `epoch` without the burn exceeding their balance (the
/// simulator's cap rule: `cap = balance / burn`). While burn is
/// suspended there is no balance cap, so this returns `u64::MAX`.
pub fn max_solutions_for_balance(balance: u128, epoch: u64) -> u64 {
    if burn_suspended(epoch) {
        return u64::MAX;
    }
    (balance / BURN_PER_SOLUTION as u128).min(u64::MAX as u128) as u64
}

/// Charge mining burn for `solutions_submitted` solutions in
/// `epoch`, against a spendable `balance`, through
/// [`crate::state::BurnCategory::Mining`].
///
/// The charge is `due` capped by the balance: a miner is never
/// charged more than they hold. `solutions_paid` is the number of
/// submitted solutions the charged burn covers; when the balance
/// caps the charge it is fewer than submitted. Burn is NOT taken
/// from bonded stake: the simulator's `burn_from_bonded` variant
/// was a rejected B2 option ((b) in ADR-066), not the decided rule.
///
/// MISSING STATE: `State` records burn only as the aggregate
/// `burns.mining` ledger and solutions only as the aggregate
/// `solutions_in_epoch` counter, so a state transition applying
/// this rule needs a per-address record of solutions submitted in
/// the epoch (or a pending per-address burn debit) to know what to
/// charge whom. The charge itself is a `State::apply_burn` with
/// `BurnCategory::Mining` for `charged`.
pub fn charge_burn(balance: u128, epoch: u64, solutions_submitted: u64) -> BurnCharge {
    let due = burn_due_for_solutions(epoch, solutions_submitted);
    let charged = due.0.min(balance);
    let solutions_paid = if burn_suspended(epoch) {
        solutions_submitted
    } else {
        (charged / BURN_PER_SOLUTION as u128) as u64
    };
    BurnCharge {
        due,
        charged: Amount(charged),
        solutions_submitted,
        solutions_paid,
        capped: charged < due.0,
    }
}

/// Verifier share of an epoch pool (ADR-077): always 0. There is
/// no verifier payment path.
pub fn verifier_share(pool: u64) -> u64 {
    pool * VERIFIER_SHARE_BPS / 10_000
}

/// Solver share of an epoch pool: the whole pool, since the
/// verifier share is 0%.
pub fn solver_pool(pool: u64) -> u64 {
    pool - verifier_share(pool)
}

/// One address's share of an epoch's solver pool, pro-rata to
/// settled points: `pool * points / total_points`, integer floor
/// (the Bitcoin floor-division rule). Zero when the address earned
/// no points or the epoch had no points at all.
///
/// The pool that pays is the **settled epoch's** pool (halving is
/// a function of the epoch that earned the points, not of the
/// settlement epoch) — the same rule `run_sim` applies.
///
/// NOTE FOR THE COORDINATOR (formula choice, needs an ADR):
/// floor division per address leaves an undistributed remainder
/// (`pool - sum of shares`, < number of earners). This function
/// leaves that remainder undistributed (unissued, as the
/// simulator records it). Whether the remainder stays unissued or
/// is handed out one unit at a time to the lowest ids (the
/// simulator's `distribute` leftover rule) is NOT decided here.
pub fn distribute_point_reward(pool: u64, points: u64, total_points: u64) -> u64 {
    if points == 0 || total_points == 0 {
        return 0;
    }
    ((pool as u128) * (points as u128) / (total_points as u128)) as u64
}

/// Distribute one epoch's pool across its earners (ADR-082):
/// floor pro-rata shares (see [`distribute_point_reward`]) plus
/// the leftover, handed out one unit at a time to the lowest
/// addresses first — the simulator's `distribute` leftover rule
/// (`sicash-economics`, one unit at a time, lowest ids first).
/// `entries` is `[(address, points)]` for one epoch; it is sorted
/// by address inside, so the result is deterministic regardless
/// of input order and identical on every node. Returns
/// `[(address, amount)]` in address order, with zero-point
/// entries dropped. The sum of amounts equals the pool whenever
/// at least one point exists (no remainder is left unissued).
pub fn distribute_epoch_rewards(
    pool: u64,
    entries: &[(crate::types::Address, u64)],
) -> Vec<(crate::types::Address, u64)> {
    let total_points: u64 = entries.iter().map(|(_, p)| *p).sum();
    if pool == 0 || total_points == 0 {
        return Vec::new();
    }
    let mut sorted: Vec<(crate::types::Address, u64)> = entries.to_vec();
    sorted.sort_by_key(|(a, _)| *a);
    // Floor shares for earners (points > 0 only). `out` stays in
    // address order, so the leftover pass below cycles lowest
    // address first.
    let mut out: Vec<(crate::types::Address, u64)> = sorted
        .iter()
        .filter(|(_, p)| *p > 0)
        .map(|(a, p)| (*a, distribute_point_reward(pool, *p, total_points)))
        .collect();
    let mut distributed: u64 = out.iter().map(|(_, amt)| *amt).sum();
    let mut leftover = pool.saturating_sub(distributed);
    // Leftover: one unit at a time, lowest address first, cycling
    // while any remains. Bounded: each pass gives at most one unit
    // per earner, and the leftover only shrinks.
    while leftover > 0 {
        let mut progressed = false;
        for (_, amt) in out.iter_mut() {
            if leftover == 0 {
                break;
            }
            *amt += 1;
            leftover -= 1;
            distributed += 1;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    debug_assert_eq!(distributed, pool);
    out
}

/// Epoch reward pool under the B5 halving schedule (ADR-069–071):
/// `INITIAL_DAILY_POOL >> (epoch / HALVING_INTERVAL_EPOCHS)`
/// (integer halving, floor — the Bitcoin rule). Must match
/// `sicash-economics::halving_pool(14_384, epoch, 730)`. Era 13
/// pays 1/day, era 14 and later pay 0; eras past 63 pay 0 (a `u64`
/// shift guard). This is the decided-value version: it uses the
/// decided constants. `daily_pool_for_epoch_with_params` is the
/// same rule with explicit parameters — the one
/// `State::settle_epoch_rewards` uses, so a genesis with test
/// parameters settles its own pool.
pub fn daily_pool_for_epoch(epoch: u64) -> u64 {
    daily_pool_for_epoch_with_params(epoch, INITIAL_DAILY_POOL, HALVING_INTERVAL_EPOCHS)
}

/// The halving rule with explicit parameters (Phase 12). `interval`
/// of 0 is treated as 1 (a genesis with interval 0 would divide by
/// zero; `State::default` and `Genesis::empty` always set the
/// decided 730, so 0 only arises from a hand-built state).
pub fn daily_pool_for_epoch_with_params(epoch: u64, initial_pool: u64, interval: u64) -> u64 {
    let interval = interval.max(1);
    let era = epoch / interval;
    if era >= 64 {
        return 0;
    }
    initial_pool >> era
}

/// Length of one epoch in seconds: 1,440 blocks x 60 s = 86,400 s
/// = 1 day (ADR-062/ADR-068).
pub fn epoch_duration_seconds() -> u64 {
    BLOCKS_PER_EPOCH * BLOCK_TARGET_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Address;

    #[test]
    fn suspension_window_is_the_derived_rule() {
        // ADR-066: N = dispute window (2) + 2, not a magic 4.
        assert_eq!(BURN_SUSPENSION_EPOCHS, DISPUTE_WINDOW_EPOCHS + 2);
        assert_eq!(BURN_SUSPENSION_EPOCHS, 4);
        assert_eq!(SETTLEMENT_DELAY_EPOCHS, DISPUTE_WINDOW_EPOCHS + 1);
        assert_eq!(SETTLEMENT_DELAY_EPOCHS, 3);
        assert_eq!(epoch_duration_seconds(), 86_400);
    }

    #[test]
    fn pow_block_reward_is_five_from_the_daily_pool() {
        // ADR-089: 5/block, PoW phase only. Per 1,440-block
        // epoch: 7,200 to miners, 7,184 left for points.
        assert_eq!(POW_BLOCK_REWARD, 5);
        assert_eq!(POW_BLOCK_REWARD * BLOCKS_PER_EPOCH, 7_200);
        assert_eq!(
            INITIAL_DAILY_POOL - POW_BLOCK_REWARD * BLOCKS_PER_EPOCH,
            7_184
        );
        // Bounded by the height trigger H: 5 * 43,200.
        assert_eq!(POW_BLOCK_REWARD * TRANSITION_HEIGHT, 216_000);
    }

    #[test]
    fn block_reward_credits_bonded_and_crosses_minimum_bond() {
        // A fresh miner: reward goes to bonded, never spendable.
        // (Spendable is not an output of this function at all: the
        // credit carries bonded_before/bonded_after only.)
        let c = credit_block_reward(0, 600).unwrap();
        assert_eq!(c.bonded_after, Amount(600));
        assert!(!c.became_validator);
        assert!(!is_active_validator(c.bonded_after.0));
        // Crossing exactly 1,000 activates the validator.
        let c = credit_block_reward(999, 1).unwrap();
        assert_eq!(c.bonded_after, Amount(1_000));
        assert!(c.became_validator);
        assert!(is_active_validator(c.bonded_after.0));
        // Already a validator: no fresh activation.
        let c = credit_block_reward(1_000, 500).unwrap();
        assert_eq!(c.bonded_after, Amount(1_500));
        assert!(!c.became_validator);
        assert!(is_active_validator(c.bonded_after.0));
        // Zero reward changes nothing and activates nobody.
        let c = credit_block_reward(0, 0).unwrap();
        assert_eq!(c.bonded_after, Amount(0));
        assert!(!c.became_validator);
    }

    #[test]
    fn block_reward_credit_overflow_is_an_error() {
        assert_eq!(
            credit_block_reward(u128::MAX, 1),
            Err(PayoutError::AmountOverflow)
        );
    }

    #[test]
    fn transition_triggers_on_stake_or_height_whichever_first() {
        // Threshold S: exactly 100,000 triggers; one less does not.
        assert!(transition_threshold_reached(100_000));
        assert!(!transition_threshold_reached(99_999));
        // Height H: exactly 43,200 triggers; one less does not.
        assert!(transition_height_reached(43_200));
        assert!(!transition_height_reached(43_199));
        // Either trigger alone suffices; neither does not.
        assert!(transition_triggered(100_000, 0));
        assert!(transition_triggered(0, 43_200));
        assert!(!transition_triggered(99_999, 43_199));
        assert!(transition_triggered(100_000, 43_200));
    }

    #[test]
    fn point_rewards_settle_at_earned_epoch_plus_three() {
        assert_eq!(settlement_epoch(0), 3);
        assert_eq!(settlement_epoch(5), 8);
        assert_eq!(settlement_epoch(100), 103);
        // Not settled during the dispute window (e, e+1, e+2);
        // settled from e+3.
        assert!(!is_settled(5, 7));
        assert!(is_settled(5, 8));
        assert!(is_settled(0, 3));
        assert!(!is_settled(0, 2));
    }

    #[test]
    fn burn_suspended_epochs_zero_to_three_effective_from_four() {
        for e in 0..4 {
            assert!(burn_suspended(e), "epoch {e} must suspend burn");
        }
        assert!(!burn_suspended(4));
        assert!(!burn_suspended(100));
    }

    #[test]
    fn burn_due_is_flat_500_per_solution_after_suspension() {
        assert_eq!(burn_due_for_solutions(0, 10), Amount::ZERO);
        assert_eq!(burn_due_for_solutions(3, 10), Amount::ZERO);
        assert_eq!(burn_due_for_solutions(4, 0), Amount::ZERO);
        assert_eq!(burn_due_for_solutions(4, 1), Amount(500));
        assert_eq!(burn_due_for_solutions(4, 3), Amount(1_500));
        assert_eq!(burn_due_for_solutions(100, 10), Amount(5_000));
        // Flat per solution, not a percentage of the pool.
        assert_eq!(
            burn_due_for_solutions(4, 2),
            Amount(2 * BURN_PER_SOLUTION as u128)
        );
    }

    #[test]
    fn burn_charge_is_capped_by_spendable_balance() {
        // Balance covers the due: full charge, nothing capped.
        let c = charge_burn(2_000, 4, 3);
        assert_eq!(c.due, Amount(1_500));
        assert_eq!(c.charged, Amount(1_500));
        assert_eq!(c.solutions_paid, 3);
        assert!(!c.capped);
        // Balance short: charged is the whole balance, only the
        // solutions it covers are paid for.
        let c = charge_burn(1_200, 4, 3);
        assert_eq!(c.due, Amount(1_500));
        assert_eq!(c.charged, Amount(1_200));
        assert_eq!(c.solutions_paid, 2);
        assert!(c.capped);
        // Zero balance: nothing charged, nothing paid.
        let c = charge_burn(0, 4, 5);
        assert_eq!(c.charged, Amount::ZERO);
        assert_eq!(c.solutions_paid, 0);
        assert!(c.capped);
        // Suspended epochs: no charge at any balance, all
        // submitted solutions count as paid (no burn owed).
        let c = charge_burn(0, 0, 5);
        assert_eq!(c.due, Amount::ZERO);
        assert_eq!(c.charged, Amount::ZERO);
        assert_eq!(c.solutions_paid, 5);
        assert!(!c.capped);
    }

    #[test]
    fn solution_cap_follows_balance_over_burn() {
        // Simulator cap rule: cap = balance / burn.
        assert_eq!(max_solutions_for_balance(1_200, 4), 2);
        assert_eq!(max_solutions_for_balance(500, 4), 1);
        assert_eq!(max_solutions_for_balance(499, 4), 0);
        assert_eq!(max_solutions_for_balance(0, 4), 0);
        // Suspended: no balance cap.
        assert_eq!(max_solutions_for_balance(0, 0), u64::MAX);
    }

    #[test]
    fn point_reward_splits_pro_rata_with_floor_division() {
        // 1 of 10 points of a 14,384 pool: floor(1438.4) = 1,438.
        assert_eq!(distribute_point_reward(14_384, 1, 10), 1_438);
        assert_eq!(distribute_point_reward(14_384, 10, 10), 14_384);
        assert_eq!(distribute_point_reward(14_384, 0, 10), 0);
        assert_eq!(distribute_point_reward(14_384, 5, 0), 0);
        assert_eq!(distribute_point_reward(0, 5, 10), 0);
        // Exact split: no remainder.
        assert_eq!(distribute_point_reward(1_000, 1, 4), 250);
    }

    #[test]
    fn verifier_share_is_zero_and_solver_pool_is_whole() {
        assert_eq!(VERIFIER_SHARE_BPS, 0);
        assert_eq!(verifier_share(14_384), 0);
        assert_eq!(verifier_share(0), 0);
        assert_eq!(solver_pool(14_384), 14_384);
        assert_eq!(solver_pool(0), 0);
    }

    #[test]
    fn daily_pool_halves_every_730_epochs() {
        assert_eq!(daily_pool_for_epoch(0), 14_384);
        assert_eq!(daily_pool_for_epoch(729), 14_384);
        assert_eq!(daily_pool_for_epoch(730), 7_192);
        assert_eq!(daily_pool_for_epoch(1_459), 7_192);
        assert_eq!(daily_pool_for_epoch(1_460), 3_596);
        assert_eq!(daily_pool_for_epoch(10_219), 1);
        assert_eq!(daily_pool_for_epoch(10_220), 0);
        // Total supply over all 14 eras is 20,996,990 (ADR-071),
        // under the 21,000,000 cap.
        let total: u64 = (0..14u64)
            .map(|era| daily_pool_for_epoch(era * 730) * 730)
            .sum();
        assert_eq!(total, 20_996_990);
        assert!(total < SUPPLY_CAP);
    }

    #[test]
    fn distribute_epoch_rewards_matches_the_simulator_leftover_rule() {
        // ADR-082: floor shares plus the leftover, one unit at a
        // time, lowest address first — the simulator's `distribute`
        // rule. Pool 10 over three equal earners: floor 3/3/3,
        // leftover 1 to the lowest address.
        let a = Address([1; 32]);
        let b = Address([2; 32]);
        let c = Address([3; 32]);
        let out = distribute_epoch_rewards(10, &[(c, 1), (a, 1), (b, 1)]);
        assert_eq!(out, vec![(a, 4), (b, 3), (c, 3)]);
        // Sum always equals the pool when points exist.
        let total: u64 = out.iter().map(|(_, amt)| *amt).sum();
        assert_eq!(total, 10);
        // Unequal weights: pool 100 over 1:2:3 — floor 16/33/50,
        // leftover 1 to the lowest address.
        let out = distribute_epoch_rewards(100, &[(a, 1), (b, 2), (c, 3)]);
        assert_eq!(out, vec![(a, 17), (b, 33), (c, 50)]);
        // Zero pool or zero points: nothing to distribute.
        assert!(distribute_epoch_rewards(0, &[(a, 1)]).is_empty());
        assert!(distribute_epoch_rewards(100, &[(a, 0)]).is_empty());
        assert!(distribute_epoch_rewards(100, &[]).is_empty());
    }
}
