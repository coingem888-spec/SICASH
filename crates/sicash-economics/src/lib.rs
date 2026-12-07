//! SICASH mining, burn, and reward simulation — Phase 5.
//!
//! A standalone, deterministic economic simulator (master plan §4,
//! Phase 5). It models independent operators, verified work,
//! resource distribution, task categories, balances, burn,
//! issuance, validator stake, growth, reward concentration, low
//! demand, and adversarial behavior — and checks the Phase 5
//! acceptance rules:
//!
//! - deterministic supply accounting (every settled epoch:
//!   distributed rewards + unissued pool == the epoch pool);
//! - burn alone earns nothing;
//! - rejected work earns no reward;
//! - difficulty and rewards do not depend on agent/node count
//!   (validated by the idle-nodes scenario, which must produce
//!   the identical difficulty trajectory);
//! - bootstrap issues (B1/B2) are represented (a bootstrap epoch
//!   with suspended burn, so the first miner can earn with a zero
//!   balance);
//! - long-term behavior is documented (see the scenario reports).
//!
//! **This is simulation only.** Nothing here issues tokens, mints,
//! or moves real balances. The "epoch reward pool" is a modelled
//! number, not an issuance rule: conversion of points to tokens
//! requires B1/B2/B4/B5 approval (ADR-031). All parameters are B5
//! simulation values, not mainnet values.
//!
//! The one rule the simulator does NOT re-implement is the
//! difficulty adjustment: it calls the core's `adjust_target`
//! over the real 256-bit target, so the dynamics it validates are
//! the dynamics the protocol implements (ADR-025). The retarget
//! sensor is the protocol-puzzle solution rate only — demand
//! solutions do not move the difficulty (see ADR-025: counting
//! them would let exogenous demand peg the difficulty at the cap;
//! the large-network scenario demonstrated this in the first
//! design and the rule was revised).
//!
//! Model assumptions (stated, not hidden):
//! - One epoch is one step. Operators have a fixed hash power per
//!   epoch (hashes/epoch) unless a power event changes it.
//! - Protocol-generated hash puzzles are the always-on baseline
//!   (Q-07, ADR-024); demand-driven VCR tasks add solutions on
//!   top, up to the demand available that epoch. When demand is
//!   low, puzzles fill the gap; when demand is high, total
//!   solutions rise and the difficulty tightens.
//! - A solution costs `burn_per_solution` (mining burn) unless the
//!   epoch is a bootstrap epoch. An operator's solutions in an
//!   epoch are capped by its balance / burn. Voluntary burn (an
//!   operator burning without solving) is tracked separately and
//!   earns nothing by construction.
//! - Demand tasks cost `demand_hashes_per_task` hashes each to
//!   solve; an operator's demand capacity is its power divided by
//!   that cost. Colluding groups solve only their own group's
//!   demand tasks (self-dealing is legitimate under the point rule
//!   — ADR-021 — but the report shows the concentration it
//!   causes); copied outputs earn nothing (one-task-one-point).
//! - Disputes are modelled as a deterministic revocation rate:
//!   `revoke_per_mille` of each epoch's points are revoked before
//!   settlement. Rewards pay only settled points (ADR-028).
//! - Rewards for epoch `e` are paid at epoch `e +
//!   DISPUTE_WINDOW_EPOCHS + 1`, from that epoch's surviving
//!   points, by the formula `Reward_i = Pool * points_i /
//!   total_points` (ADR-030/ADR-031). A share of the pool is
//!   reserved for verifiers, split pro-rata by verifications
//!   performed that epoch (ADR-029). Undistributed pool (no points,
//!   no verifications) is recorded as unissued, never minted.
//! - All arithmetic is integer-only (u64/u128). No randomness: the
//!   same inputs always produce the same report.

use sicash_core::difficulty::{adjust_target, difficulty_bits, floor_target};
use sicash_core::{DISPUTE_WINDOW_EPOCHS, TARGET_SOLUTIONS_PER_EPOCH};

pub mod scenarios;

/// How settled rewards are credited to an operator (B2 payout
/// path — the honest gap in the original bootstrap model, where
/// rewards were tracked but never became spendable). The payout
/// path is a stated design choice per scenario, never assumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayoutMode {
    /// Rewards are tracked in `rewards[]` only, never credited
    /// to a balance (the original behaviour; ADR-031: no mint
    /// exists anywhere, so the model pays simulated rewards, not
    /// balances).
    None,
    /// Settled rewards credit the operator's spendable `balance`.
    /// This is the payout path a scenario must state when a miner
    /// needs spendable SICASH to pay burn.
    Spendable,
    /// Settled rewards credit the operator's `bonded` stake
    /// (ADR-064 auto-bond: bonded, NOT spendable). A miner whose
    /// rewards auto-bond holds stake but no spendable balance.
    Bonded,
}

impl Default for PayoutMode {
    fn default() -> Self {
        PayoutMode::None
    }
}

/// Simulation parameters. All values are B5 simulation values,
/// not mainnet values (ADR-031).
#[derive(Clone, Debug)]
pub struct SimParams {
    /// Target verified solutions per epoch (mirrors the core
    /// constant by default).
    pub target_solutions_per_epoch: u64,
    /// Modelled epoch reward pool, in simulated token units.
    /// This is NOT issuance — it is the number the reward formula
    /// distributes in the model.
    pub epoch_reward_pool: u64,
    /// Verifier share of the pool, in basis points (1000 = 10%).
    /// Split pro-rata by verifications performed in the epoch
    /// (ADR-029, simulation-only).
    pub verifier_share_bps: u64,
    /// Mining burn charged per solution, in simulated token units.
    /// Zero means no burn requirement.
    pub burn_per_solution: u64,
    /// Epochs at the start of the run with the burn suspended
    /// (B2 bootstrap model): the first miner can earn with a zero
    /// balance. From this epoch on, burn is required.
    pub bootstrap_epochs: u64,
    /// Demand tasks available per epoch (public demand, solved by
    /// anyone pro-rata to power).
    pub demand_per_epoch: u64,
    /// Demand tasks available per epoch that only the colluding
    /// group may solve (self-dealing model). Zero by default.
    pub group_demand_per_epoch: u64,
    /// Hashes one demand task costs to solve.
    pub demand_hashes_per_task: u64,
    /// Deterministic dispute revocation: per-mille of each
    /// epoch's points revoked before settlement.
    pub revoke_per_mille: u64,
    /// Copy attempts per epoch (copied outputs submitted after the
    /// first solver). They always earn nothing.
    pub copy_attempts_per_epoch: u64,
    /// Halving interval, in epochs (B5 emission, ADR-069–071).
    /// Zero (the default) means no halving: every epoch's pool
    /// is `epoch_reward_pool`, preserving the original behaviour.
    /// When non-zero, the pool of epoch `e` is
    /// `epoch_reward_pool >> (e / halving_interval_epochs)`
    /// (integer halving, floor — the Bitcoin rule): the pool
    /// halves every interval and reaches zero after enough eras.
    /// The pool that pays out is the pool of the epoch that
    /// settled, not the pool of the epoch in which it settles.
    pub halving_interval_epochs: u64,
    /// Number of epochs to simulate.
    pub epochs: u64,
    /// How settled rewards are credited (B2 payout path).
    /// Default `None` preserves the original behaviour.
    pub payout: PayoutMode,
    /// When true, a burn charge the spendable balance cannot
    /// cover is taken from the operator's bonded stake instead
    /// (B2 scenario (b) fix variant: burn payable from bonded
    /// stake). Also raises the solution cap by `bonded / burn`.
    pub burn_from_bonded: bool,
    /// Burn-free solutions per operator (B2 scenario (c)
    /// per-miner waiver). Each operator's first N solutions cost
    /// no burn. Zero by default.
    pub free_solutions_per_operator: u64,
    /// Power events: (epoch, multiplier per-mille) applied to
    /// every operator's power at that epoch (e.g. 10_000 = x10
    /// growth, 100 = /10 contraction).
    pub power_events: Vec<(u64, u64)>,
}

impl Default for SimParams {
    fn default() -> Self {
        Self {
            target_solutions_per_epoch: TARGET_SOLUTIONS_PER_EPOCH,
            epoch_reward_pool: 1_000_000,
            verifier_share_bps: 1_000,
            burn_per_solution: 0,
            bootstrap_epochs: 0,
            demand_per_epoch: 0,
            group_demand_per_epoch: 0,
            demand_hashes_per_task: 1_000,
            revoke_per_mille: 0,
            copy_attempts_per_epoch: 0,
            halving_interval_epochs: 0,
            epochs: 50,
            payout: PayoutMode::None,
            burn_from_bonded: false,
            free_solutions_per_operator: 0,
            power_events: Vec::new(),
        }
    }
}

/// One simulated operator: an agent running a node. Identity is
/// the `id` only — the model does not care which machine hosts it
/// (agent-native nodes, master plan §1.1).
#[derive(Clone, Debug)]
pub struct Operator {
    /// Operator id (0..n, in order; distribution remainders go
    /// to lower ids first — deterministic).
    pub id: u32,
    /// Hash power per epoch (hashes the operator can try).
    pub power: u64,
    /// Simulated token balance (pays the mining burn).
    pub balance: u64,
    /// Bonded stake (ADR-064 auto-bond). Not spendable; pays burn
    /// only when `burn_from_bonded` is set. Credited by the
    /// `PayoutMode::Bonded` payout path.
    pub bonded: u64,
    /// Colluding group id, if any. Group members solve only the
    /// group's demand tasks plus the public demand and puzzles.
    pub group: Option<u32>,
    /// Tokens the operator burns every epoch without solving
    /// (voluntary burn). Earns nothing by construction.
    pub voluntary_burn: u64,
}

impl Operator {
    /// A plain operator: `power` hashes/epoch, `balance` tokens.
    pub fn new(id: u32, power: u64, balance: u64) -> Self {
        Self {
            id,
            power,
            balance,
            bonded: 0,
            group: None,
            voluntary_burn: 0,
        }
    }
}

/// What happened in one simulated epoch.
#[derive(Clone, Debug, Default)]
pub struct EpochOutcome {
    pub epoch: u64,
    /// Difficulty in leading-zero bits at the START of the epoch.
    pub difficulty_bits: u32,
    pub puzzle_solutions: u64,
    pub demand_solutions: u64,
    pub total_solutions: u64,
    /// Points earned this epoch (== total solutions; 1 solution
    /// = 1 point), before dispute revocation.
    pub points: u64,
    /// Points revoked by (modelled) upheld disputes.
    pub revoked_points: u64,
    /// Mining burn charged this epoch (solutions * burn).
    pub burned: u64,
    /// Voluntary burn this epoch (earns nothing).
    pub voluntary_burned: u64,
    /// Rewards paid this epoch (for the epoch that just settled,
    /// if any). Zero while no epoch has settled yet.
    pub issued: u64,
    /// Pool of the epoch that settled in this epoch (0 while
    /// nothing has settled yet). Supply accounting for a settled
    /// epoch is `issued + unissued == pool`; with halving, the
    /// pool is the settled epoch's pool, not the current epoch's.
    pub pool: u64,
    /// Pool of the settled epoch that was not distributed (no
    /// points / no verifications). Recorded, never minted.
    pub unissued: u64,
    /// Copy attempts rejected this epoch (always earn nothing).
    pub copies_rejected: u64,
}

/// The full result of one simulation run.
#[derive(Clone, Debug)]
pub struct SimReport {
    pub scenario: &'static str,
    pub epochs: Vec<EpochOutcome>,
    /// Total simulated rewards distributed over the run.
    pub total_issued: u64,
    /// Total mining burn charged over the run.
    pub total_burned: u64,
    /// Total voluntary burn over the run (earned nothing).
    pub total_voluntary_burned: u64,
    /// Total points earned (before revocation).
    pub total_points: u64,
    /// Total points revoked by disputes before settlement.
    pub total_revoked_points: u64,
    /// Total copy attempts rejected.
    pub total_copies_rejected: u64,
    /// Points earned in epochs that had not settled by the end
    /// of the run (not paid — the settlement delay).
    pub pending_points: u64,
    /// Cumulative reward share of the single largest earner, in
    /// per-mille (1000 = everything).
    pub top1_reward_share_per_mille: u64,
    /// Cumulative reward share of the top decile of earners, in
    /// per-mille.
    pub top_decile_reward_share_per_mille: u64,
    /// Difficulty in bits at the end of the run.
    pub final_difficulty_bits: u32,
    /// Cumulative simulated rewards per operator id.
    pub rewards: Vec<u64>,
    /// Cumulative points per operator id (before revocation).
    pub points_by_operator: Vec<u64>,
    /// Spendable balance per operator id at the end of the run.
    /// (B2 closing equation: initial + issued == final balances
    /// + final bonded + burned + voluntary burned.)
    pub final_balances: Vec<u64>,
    /// Bonded stake per operator id at the end of the run.
    pub final_bonded: Vec<u64>,
}

/// Epoch reward pool under the B5 halving schedule (ADR-069–071).
///
/// `initial_pool >> (epoch / interval)`: integer halving, floor,
/// the Bitcoin rule. `interval == 0` disables halving (the pool
/// is constant). Era 64 or later shifts to zero (the pool is
/// exhausted long before that: 14,384 halves to zero in 14 eras).
pub fn halving_pool(initial_pool: u64, epoch: u64, interval_epochs: u64) -> u64 {
    if interval_epochs == 0 {
        return initial_pool;
    }
    let era = epoch / interval_epochs;
    if era >= 64 {
        return 0;
    }
    initial_pool >> era
}

/// Expected puzzle solutions for `power` hashes at `target`.
///
/// `solutions = power * target / 2^256`, computed from the top 64
/// bits of the target: `power * (target >> 192) / 2^64`. The
/// ignored low 192 bits underestimate by less than
/// `power / 2^64` solutions — negligible for the modelled powers
/// (< 2^40 hashes/epoch). Valid while the difficulty is at most
/// 64 bits: above that the top 64 bits are zero and the function
/// returns 0, which is the correct qualitative behavior (the
/// network is far too hard for the modelled power, so the
/// difficulty loosens by the maximum factor each epoch until
/// solutions resume). Scenarios assert the difficulty stays in
/// range.
pub fn solutions_for_power(power: u64, target: &[u8; 32]) -> u64 {
    let mut top = [0u8; 8];
    top.copy_from_slice(&target[..8]);
    let top = u64::from_be_bytes(top);
    (((power as u128) * (top as u128)) >> 64) as u64
}

/// Distribute `total` units pro-rata to `weights`, capped per
/// operator at `caps`, deterministically: integer division first,
/// then the leftover one unit at a time to the lowest ids with
/// remaining capacity. Returns the allocation and the amount that
/// could not be distributed (caps bound). With uncapped weights
/// (`caps` all `u64::MAX`) the undistributed amount is 0 whenever
/// the total weight is non-zero.
fn distribute(total: u64, weights: &[u64], caps: &[u64]) -> (Vec<u64>, u64) {
    let n = weights.len();
    let mut out = vec![0u64; n];
    let weight_sum: u128 = weights.iter().map(|w| *w as u128).sum();
    if total == 0 || weight_sum == 0 {
        return (out, total);
    }
    let mut distributed: u64 = 0;
    for i in 0..n {
        let share = ((total as u128) * (weights[i] as u128) / weight_sum) as u64;
        let share = share.min(caps[i]);
        out[i] = share;
        distributed += share;
    }
    let mut leftover = total.saturating_sub(distributed);
    // One unit at a time, lowest ids first, cycling while any
    // capacity remains. Bounded: each pass distributes at most
    // one unit per operator, and leftover only shrinks.
    while leftover > 0 {
        let mut progressed = false;
        for i in 0..n {
            if leftover == 0 {
                break;
            }
            if out[i] < caps[i] {
                out[i] += 1;
                leftover -= 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    (out, leftover)
}

/// Run one simulation. `operators` is mutated (powers change with
/// power events; balances fall as burn is charged). Returns the
/// report. Deterministic: same inputs, same report.
pub fn run_sim(
    scenario: &'static str,
    params: &SimParams,
    operators: &mut [Operator],
) -> SimReport {
    let n = operators.len();
    let mut target = floor_target();
    let mut rewards = vec![0u64; n];
    let mut points_by_operator = vec![0u64; n];
    let mut total_issued = 0u64;
    let mut total_burned = 0u64;
    let mut total_voluntary_burned = 0u64;
    let mut total_points = 0u64;
    let mut total_revoked_points = 0u64;
    let mut total_copies_rejected = 0u64;
    let mut epochs = Vec::new();
    // Remaining per-miner burn-free solutions (B2 scenario (c)
    // waiver). Decremented as free solutions are used.
    let mut free_left: Vec<u64> = vec![params.free_solutions_per_operator; n];
    // Settled-epoch queue: (epoch, settled points per operator,
    // verifications per operator). Rewards for epoch e are paid
    // at epoch e + window + 1.
    let mut pending: Vec<(u64, Vec<u64>, Vec<u64>)> = Vec::new();

    for epoch in 0..params.epochs {
        // Power events apply at the start of the epoch.
        for (at, mult_per_mille) in &params.power_events {
            if *at == epoch {
                for op in operators.iter_mut() {
                    op.power = ((op.power as u128) * (*mult_per_mille as u128) / 1000) as u64;
                }
            }
        }
        let difficulty = difficulty_bits(&target);
        let burn = if epoch < params.bootstrap_epochs {
            0
        } else {
            params.burn_per_solution
        };
        let total_power: u64 = operators.iter().map(|op| op.power).sum();

        // Per-operator solution cap from the balance (burn), the
        // remaining per-miner free solutions, and (when
        // burn_from_bonded) the bonded stake.
        let caps: Vec<u64> = operators
            .iter()
            .zip(free_left.iter())
            .map(|(op, free)| {
                if burn == 0 {
                    u64::MAX
                } else {
                    let mut cap = free.saturating_add(op.balance / burn);
                    if params.burn_from_bonded {
                        cap = cap.saturating_add(op.bonded / burn);
                    }
                    cap
                }
            })
            .collect();
        let weights: Vec<u64> = operators.iter().map(|op| op.power).collect();

        // Protocol puzzles: the always-on baseline.
        let puzzle_total = solutions_for_power(total_power, &target);
        let (puzzle, _) = distribute(puzzle_total, &weights, &caps);

        // Demand tasks: public demand for everyone, group demand
        // for group members only. Capacity is power divided by the
        // per-task cost; the balance cap binds after puzzles.
        let demand_capacity: Vec<u64> = operators
            .iter()
            .map(|op| op.power / params.demand_hashes_per_task.max(1))
            .collect();
        let remaining_caps: Vec<u64> = caps
            .iter()
            .zip(puzzle.iter())
            .map(|(c, p)| c.saturating_sub(*p))
            .collect();
        let demand_caps: Vec<u64> = demand_capacity
            .iter()
            .zip(remaining_caps.iter())
            .map(|(d, r)| (*d).min(*r))
            .collect();
        let public_capacity: u64 = demand_caps.iter().sum();
        let public_demand = params.demand_per_epoch.min(public_capacity);
        let (public_solved, _) = distribute(public_demand, &weights, &demand_caps);
        // Group demand: only operators in a group, pro-rata to
        // their power, capped by their remaining demand capacity.
        let group_weights: Vec<u64> = operators
            .iter()
            .map(|op| if op.group.is_some() { op.power } else { 0 })
            .collect();
        // Group capacity left after public solving: only what
        // group members themselves consumed counts against it.
        let group_public_used: u64 = operators
            .iter()
            .zip(public_solved.iter())
            .map(|(op, p)| if op.group.is_some() { *p } else { 0 })
            .sum();
        let group_capacity: u64 = operators
            .iter()
            .zip(demand_caps.iter())
            .map(|(op, c)| if op.group.is_some() { *c } else { 0 })
            .sum();
        let group_remaining: Vec<u64> = demand_caps
            .iter()
            .zip(public_solved.iter())
            .map(|(c, p)| c.saturating_sub(*p))
            .collect();
        let group_demand = params
            .group_demand_per_epoch
            .min(group_capacity.saturating_sub(group_public_used));
        let (group_solved, _) = distribute(group_demand, &group_weights, &group_remaining);

        let mut points = vec![0u64; n];
        let mut burned_this_epoch = 0u64;
        for i in 0..n {
            let solved = puzzle[i] + public_solved[i] + group_solved[i];
            points[i] = solved;
            points_by_operator[i] += solved;
            if burn > 0 && solved > 0 {
                // Free solutions first (per-miner waiver), then
                // the burn is charged to the spendable balance,
                // then (when burn_from_bonded) to bonded stake.
                // The cap guarantees the charge fits the balance
                // (+ bonded when allowed); saturate defensively.
                let free_used = solved.min(free_left[i]);
                free_left[i] -= free_used;
                let charged = solved - free_used;
                let charge = charged.saturating_mul(burn);
                let from_balance = charge.min(operators[i].balance);
                operators[i].balance -= from_balance;
                let remainder = charge - from_balance;
                if remainder > 0 {
                    debug_assert!(params.burn_from_bonded);
                    operators[i].bonded =
                        operators[i].bonded.saturating_sub(remainder);
                }
                burned_this_epoch += charge;
            }
        }
        let puzzle_solutions: u64 = puzzle.iter().sum();
        let demand_solutions: u64 =
            public_solved.iter().sum::<u64>() + group_solved.iter().sum::<u64>();
        let epoch_points: u64 = points.iter().sum();
        total_points += epoch_points;

        // Voluntary burn: charged, tracked, earns nothing.
        let mut voluntary_this_epoch = 0u64;
        for op in operators.iter_mut() {
            if op.voluntary_burn > 0 {
                let charge = op.voluntary_burn.min(op.balance);
                op.balance -= charge;
                voluntary_this_epoch += charge;
            }
        }
        total_voluntary_burned += voluntary_this_epoch;

        // Copies: rejected by the one-task-one-point rule; they
        // never enter the points.
        let copies = params.copy_attempts_per_epoch;
        total_copies_rejected += copies;

        // Disputes: deterministic revocation of a per-mille share
        // of this epoch's points, before settlement.
        let mut settled_points = vec![0u64; n];
        let mut revoked_this_epoch = 0u64;
        for i in 0..n {
            let revoked = points[i] * params.revoke_per_mille / 1000;
            revoked_this_epoch += revoked;
            settled_points[i] = points[i] - revoked;
        }
        total_revoked_points += revoked_this_epoch;

        // Verifications: one per solution, spread pro-rata to
        // power across the operators doing work. An idle operator
        // (power 0) performs no verifications and earns no
        // verifier share — verification is work done by active
        // nodes, not a reward for merely existing. (A production
        // rule could assign verifications round-robin among all
        // bonded validators instead; the split is a B5 parameter,
        // and the simulator models the power-pro-rata assignment.)
        let total_solutions = epoch_points;
        let no_caps = vec![u64::MAX; n];
        let (verifications, _) = distribute(total_solutions, &weights, &no_caps);
        pending.push((epoch, settled_points, verifications));

        // Settlement: pay the epoch that just left the dispute
        // window (ADR-028: disputable while current_epoch <=
        // verified_epoch + window, so epoch e settles at e +
        // window + 1).
        let mut issued_this_epoch = 0u64;
        let mut unissued_this_epoch = 0u64;
        let mut settled_pool_this_epoch = 0u64;
        let settle_at = epoch.saturating_sub(DISPUTE_WINDOW_EPOCHS + 1);
        if epoch >= DISPUTE_WINDOW_EPOCHS + 1 {
            if let Some(pos) = pending.iter().position(|(e, _, _)| *e == settle_at) {
                let (_, settled, verifs) = pending.remove(pos);
                // The pool that pays out is the SETTLED epoch's
                // pool (halving is a function of the epoch that
                // earned the points, not of the settlement epoch).
                settled_pool_this_epoch =
                    halving_pool(params.epoch_reward_pool, settle_at, params.halving_interval_epochs);
                let solver_pool =
                    settled_pool_this_epoch * (10_000 - params.verifier_share_bps) / 10_000;
                let verifier_pool =
                    settled_pool_this_epoch * params.verifier_share_bps / 10_000;
                let (solver_rewards, solver_unissued) = distribute(solver_pool, &settled, &no_caps);
                let (verifier_rewards, verifier_unissued) =
                    distribute(verifier_pool, &verifs, &no_caps);
                for i in 0..n {
                    let paid = solver_rewards[i] + verifier_rewards[i];
                    rewards[i] += paid;
                    issued_this_epoch += paid;
                    // B2 payout path: credit the settled reward
                    // to the spendable balance or to bonded stake.
                    // `None` (the default) credits nothing — the
                    // original behaviour (ADR-031).
                    match params.payout {
                        PayoutMode::Spendable => operators[i].balance += paid,
                        PayoutMode::Bonded => operators[i].bonded += paid,
                        PayoutMode::None => {}
                    }
                }
                unissued_this_epoch = solver_unissued + verifier_unissued;
                // The pool remainder from the integer split of
                // solver/verifier shares is unissued too.
                unissued_this_epoch += settled_pool_this_epoch - solver_pool - verifier_pool;
                // Supply accounting for this settled epoch: what
                // was issued plus what was not must equal the
                // settled epoch's pool (halved, when halving).
                debug_assert_eq!(
                    issued_this_epoch + unissued_this_epoch,
                    settled_pool_this_epoch,
                    "settled epoch {settle_at}: supply must reconcile"
                );
                total_issued += issued_this_epoch;
            }
        }
        total_burned += burned_this_epoch;

        epochs.push(EpochOutcome {
            epoch,
            difficulty_bits: difficulty,
            puzzle_solutions,
            demand_solutions,
            total_solutions,
            points: epoch_points,
            revoked_points: revoked_this_epoch,
            burned: burned_this_epoch,
            voluntary_burned: voluntary_this_epoch,
            issued: issued_this_epoch,
            unissued: unissued_this_epoch,
            pool: settled_pool_this_epoch,
            copies_rejected: copies,
        });

        // Difficulty retarget from the OBSERVED PUZZLE solution
        // rate (ADR-025): the same rule the protocol runs, on the
        // real target. Demand solutions do not move the difficulty
        // — only the protocol puzzles it controls do. Idle nodes
        // change nothing: they solve nothing, so they do not move
        // the count.
        target = adjust_target(&target, puzzle_solutions, params.target_solutions_per_epoch);
    }

    // Points in epochs that never settled are pending, not paid.
    let pending_points: u64 = pending
        .iter()
        .flat_map(|(_, settled, _)| settled.iter())
        .sum();

    // Concentration: top-1 and top-decile shares of cumulative
    // rewards, in per-mille.
    let mut sorted = rewards.clone();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    let top1 = if total_issued > 0 {
        sorted.first().copied().unwrap_or(0) * 1000 / total_issued
    } else {
        0
    };
    let decile_count = (n / 10).max(1).min(n);
    let top_decile_sum: u64 = sorted.iter().take(decile_count).sum();
    let top_decile = if total_issued > 0 {
        top_decile_sum * 1000 / total_issued
    } else {
        0
    };

    SimReport {
        scenario,
        epochs,
        total_issued,
        total_burned,
        total_voluntary_burned,
        total_points,
        total_revoked_points,
        total_copies_rejected,
        pending_points,
        top1_reward_share_per_mille: top1,
        top_decile_reward_share_per_mille: top_decile,
        final_difficulty_bits: difficulty_bits(&target),
        rewards,
        points_by_operator,
        final_balances: operators.iter().map(|op| op.balance).collect(),
        final_bonded: operators.iter().map(|op| op.bonded).collect(),
    }
}

/// Total rewards distributed by a report (must equal
/// `total_issued` — the supply-accounting invariant).
pub fn rewards_sum(report: &SimReport) -> u64 {
    report.rewards.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribute_is_pro_rata_and_deterministic() {
        let (alloc, left) = distribute(10, &[1, 1, 1], &[u64::MAX; 3]);
        assert_eq!(alloc, vec![4, 3, 3]);
        assert_eq!(left, 0);
        let (alloc, left) = distribute(100, &[1, 2, 3], &[u64::MAX; 3]);
        assert_eq!(alloc, vec![17, 33, 50]);
        assert_eq!(left, 0);
        // Caps bind: the capped operator keeps its cap, the rest
        // is undistributed.
        let (alloc, left) = distribute(10, &[1, 1], &[3, u64::MAX]);
        assert_eq!(alloc, vec![3, 7]);
        assert_eq!(left, 0);
        let (alloc, left) = distribute(10, &[1, 1], &[3, 3]);
        assert_eq!(alloc, vec![3, 3]);
        assert_eq!(left, 4);
        // Zero weight: nothing distributed.
        let (alloc, left) = distribute(5, &[0, 0], &[u64::MAX; 2]);
        assert_eq!(alloc, vec![0, 0]);
        assert_eq!(left, 5);
    }

    #[test]
    fn halving_pool_follows_the_bitcoin_rule() {
        // ADR-069–071 values: initial pool 14,384/day, interval
        // 730 epochs. Pool is the initial pool shifted right by
        // the era (floor division by 2^era).
        assert_eq!(halving_pool(14_384, 0, 730), 14_384);
        assert_eq!(halving_pool(14_384, 729, 730), 14_384);
        assert_eq!(halving_pool(14_384, 730, 730), 7_192);
        assert_eq!(halving_pool(14_384, 1_459, 730), 7_192);
        assert_eq!(halving_pool(14_384, 1_460, 730), 3_596);
        assert_eq!(halving_pool(14_384, 10_219, 730), 1);
        assert_eq!(halving_pool(14_384, 10_220, 730), 0);
        // Interval 0 disables halving: the pool is constant.
        assert_eq!(halving_pool(14_384, 100_000, 0), 14_384);
        // Era 64+ is zero, never a shift panic.
        assert_eq!(halving_pool(14_384, 730 * 64, 730), 0);
        // Total supply over all eras (14 eras) is 20,996,990 —
        // the ADR-071 figure, 3,010 under the 21,000,000 cap.
        let total: u64 = (0..14u64).map(|era| halving_pool(14_384, era * 730, 730) * 730).sum();
        assert_eq!(total, 20_996_990);
    }

    #[test]
    fn solutions_for_power_matches_expected_hashes() {
        // Floor target (8 bits): 256 hashes per solution.
        let t = floor_target();
        assert_eq!(solutions_for_power(256, &t), 1);
        assert_eq!(solutions_for_power(2560, &t), 10);
        assert_eq!(solutions_for_power(100, &t), 0);
        // 16 bits: 65,536 hashes per solution.
        let t = sicash_core::difficulty::target_for_bits(16);
        assert_eq!(solutions_for_power(65_536, &t), 1);
        assert_eq!(solutions_for_power(65_536 * 10, &t), 10);
    }

    #[test]
    fn supply_accounting_reconciles_every_settled_epoch() {
        let params = SimParams {
            epochs: 20,
            ..Default::default()
        };
        let mut ops: Vec<Operator> = (0..5)
            .map(|i| Operator::new(i, 10_000, 1_000_000))
            .collect();
        let report = run_sim("test", &params, &mut ops);
        for e in &report.epochs {
            // An epoch either settled (issued + unissued == the
            // settled epoch's pool) or has not settled yet
            // (both zero, pool zero).
            assert!(
                (e.issued == 0 && e.unissued == 0 && e.pool == 0)
                    || e.issued + e.unissued == e.pool,
                "epoch {}: issued {} + unissued {} != pool {}",
                e.epoch,
                e.issued,
                e.unissued,
                e.pool
            );
        }
        assert_eq!(rewards_sum(&report), report.total_issued);
    }

    #[test]
    fn burn_alone_earns_nothing() {
        let params = SimParams {
            epochs: 10,
            burn_per_solution: 10,
            ..Default::default()
        };
        let mut ops = vec![
            Operator::new(0, 10_000, 1_000_000),
            Operator {
                voluntary_burn: 5_000,
                ..Operator::new(1, 0, 1_000_000)
            },
        ];
        let report = run_sim("test", &params, &mut ops);
        assert_eq!(report.points_by_operator[1], 0);
        assert_eq!(report.rewards[1], 0);
        assert!(report.total_voluntary_burned > 0);
    }

    #[test]
    fn idle_nodes_do_not_move_difficulty() {
        // Same run with and without 1000 idle operators: the
        // difficulty trajectory must be identical (Q-10).
        let params = SimParams {
            epochs: 30,
            ..Default::default()
        };
        let mut base: Vec<Operator> = (0..5)
            .map(|i| Operator::new(i, 10_000, 1_000_000))
            .collect();
        let mut with_idle = base.clone();
        for i in 5..1005 {
            with_idle.push(Operator::new(i, 0, 0));
        }
        let a = run_sim("base", &params, &mut base);
        let b = run_sim("idle", &params, &mut with_idle);
        let bits_a: Vec<u32> = a.epochs.iter().map(|e| e.difficulty_bits).collect();
        let bits_b: Vec<u32> = b.epochs.iter().map(|e| e.difficulty_bits).collect();
        assert_eq!(bits_a, bits_b);
        assert_eq!(a.total_points, b.total_points);
    }

    #[test]
    fn difficulty_tracks_a_tenfold_power_jump() {
        // Power x10 at epoch 10: solutions spike, then the
        // difficulty tightens until the rate returns near target.
        let params = SimParams {
            epochs: 30,
            power_events: vec![(10, 10_000)],
            ..Default::default()
        };
        let mut ops: Vec<Operator> = (0..5)
            .map(|i| Operator::new(i, 10_000, 1_000_000))
            .collect();
        let report = run_sim("growth", &params, &mut ops);
        // Before the jump the rate is near target (10/epoch).
        assert!((5..=20).contains(&report.epochs[9].total_solutions));
        // The jump epoch spikes to ~10x.
        assert!(report.epochs[10].total_solutions >= 80);
        // Within 5 epochs the rate is back near target and the
        // difficulty has risen by at least 2 bits (~4x harder).
        assert!((5..=20).contains(&report.epochs[15].total_solutions));
        assert!(report.epochs[15].difficulty_bits >= report.epochs[9].difficulty_bits + 2);
    }

    #[test]
    fn bootstrap_epoch_lets_the_first_miner_earn_with_zero_balance() {
        // B2 model: epoch 0 has no burn requirement, so a miner
        // with a zero balance earns the first reward; from epoch 1
        // burn is required and the same miner (still broke, never
        // paid in tokens — the model pays simulated rewards, not
        // balances) cannot solve.
        let params = SimParams {
            epochs: 6,
            bootstrap_epochs: 1,
            burn_per_solution: 100,
            ..Default::default()
        };
        let mut ops = vec![Operator::new(0, 10_000, 0)];
        let report = run_sim("bootstrap", &params, &mut ops);
        assert!(report.epochs[0].total_solutions > 0);
        assert_eq!(report.epochs[0].burned, 0);
        assert!(report.epochs[1].total_solutions == 0);
        assert!(report.total_issued > 0, "the first miner is paid");
    }
}
