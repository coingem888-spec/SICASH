//! Named Phase 5 scenarios (master plan §4, Phase 5 acceptance).
//! Each scenario is one `run_sim` call with stated parameters;
//! the report is the evidence. Scenario-specific assertions live
//! in the tests below; the cross-scenario invariants (supply
//! accounting, burn earns nothing, idle nodes cannot move
//! difficulty) are asserted in `crate` tests.

use crate::{run_sim, Operator, PayoutMode, SimParams, SimReport};

/// 5 operators, balanced power, 50 epochs, light public demand.
pub fn small_network() -> SimReport {
    let params = SimParams {
        epochs: 50,
        demand_per_epoch: 5,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..5)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    run_sim("small-network", &params, &mut ops)
}

/// 50 operators, varied power (1x..5x), 100 epochs, public demand.
pub fn medium_network() -> SimReport {
    let params = SimParams {
        epochs: 100,
        demand_per_epoch: 20,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..50)
        .map(|i| Operator::new(i, 10_000 * ((i % 5) + 1) as u64, 1_000_000))
        .collect();
    run_sim("medium-network", &params, &mut ops)
}

/// 500 operators, 100 epochs — the large-network case.
pub fn large_network() -> SimReport {
    let params = SimParams {
        epochs: 100,
        demand_per_epoch: 100,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..500)
        .map(|i| Operator::new(i, 10_000 * ((i % 5) + 1) as u64, 1_000_000))
        .collect();
    run_sim("large-network", &params, &mut ops)
}

/// Rapid growth: total power x10 at epoch 10. The difficulty must
/// track the jump (solutions spike, then return near target).
pub fn rapid_growth() -> SimReport {
    let params = SimParams {
        epochs: 40,
        power_events: vec![(10, 10_000)],
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..10)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    run_sim("rapid-growth", &params, &mut ops)
}

/// Contraction: total power /10 at epoch 20. The difficulty must
/// loosen; with sustained low power it falls back toward the floor.
pub fn contraction() -> SimReport {
    let params = SimParams {
        epochs: 60,
        power_events: vec![(10, 10_000), (20, 100)],
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..10)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    run_sim("contraction", &params, &mut ops)
}

/// High burn, little useful work: one operator burns 5,000/epoch
/// voluntarily with no power; the others mine normally with a
/// steep burn per solution. The burner must earn nothing.
pub fn high_burn_low_work() -> SimReport {
    let params = SimParams {
        epochs: 30,
        burn_per_solution: 500,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..5)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    ops.push(Operator {
        voluntary_burn: 5_000,
        ..Operator::new(5, 0, 1_000_000)
    });
    run_sim("high-burn-low-work", &params, &mut ops)
}

/// High useful work, low token balances: operators can solve but
/// their balances cap how much burn they can pay, so solutions
/// run below the target rate and the difficulty loosens.
pub fn high_work_low_balances() -> SimReport {
    let params = SimParams {
        epochs: 30,
        burn_per_solution: 100,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..5).map(|i| Operator::new(i, 10_000, 300)).collect();
    run_sim("high-work-low-balances", &params, &mut ops)
}

/// Collusion: 5 operators in one group solve only their own
/// group's demand tasks (self-dealing) while 45 honest operators
/// mine puzzles and public demand; 50 copy attempts per epoch are
/// rejected. Self-solving earns points (legitimate under the point
/// rule — ADR-021); the report shows the concentration it causes.
/// Copies earn nothing.
pub fn collusion() -> SimReport {
    let params = SimParams {
        epochs: 60,
        demand_per_epoch: 20,
        group_demand_per_epoch: 100,
        copy_attempts_per_epoch: 50,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..50)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    for op in ops.iter_mut().take(5) {
        op.group = Some(1);
    }
    run_sim("collusion", &params, &mut ops)
}

/// Dispute storm: 20% of every epoch's points are revoked before
/// settlement. Rewards must exclude the revoked points.
pub fn dispute_storm() -> SimReport {
    let params = SimParams {
        epochs: 30,
        demand_per_epoch: 10,
        revoke_per_mille: 200,
        ..Default::default()
    };
    let mut ops: Vec<Operator> = (0..10)
        .map(|i| Operator::new(i, 10_000, 1_000_000))
        .collect();
    run_sim("dispute-storm", &params, &mut ops)
}

/// Bootstrap (B2): one miner with a zero balance, one bootstrap
/// epoch with the burn suspended, then burn required.
pub fn bootstrap_first_miner() -> SimReport {
    let params = SimParams {
        epochs: 10,
        bootstrap_epochs: 1,
        burn_per_solution: 100,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0)];
    run_sim("bootstrap-first-miner", &params, &mut ops)
}

/// B2 (a): bootstrap epoch with settlement-aware length.
/// Burn is suspended for the first `bootstrap_epochs` epochs;
/// settled rewards credit the spendable balance (payout path:
/// rewards -> balance at settlement). The first miner starts
/// with a zero balance.
pub fn bootstrap_settlement_aware(bootstrap_epochs: u64) -> SimReport {
    let params = SimParams {
        epochs: 12,
        bootstrap_epochs,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0)];
    run_sim("bootstrap-settlement-aware", &params, &mut ops)
}

/// B2 (b): collapse into B1 — no burn during the PoW era; the
/// burn rule starts at the PoS transition (epoch
/// `transition_epoch`, the height branch H of ADR-063).
/// PoW-era rewards auto-bond (payout path: rewards -> bonded,
/// NOT spendable, per ADR-064). `burn_from_bonded` selects the
/// fix variant: when true, burn may be paid from bonded stake.
pub fn pow_era_no_burn(transition_epoch: u64, burn_from_bonded: bool) -> SimReport {
    let params = SimParams {
        epochs: transition_epoch + 6,
        bootstrap_epochs: transition_epoch,
        burn_per_solution: 100,
        payout: PayoutMode::Bonded,
        burn_from_bonded,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0)];
    run_sim("pow-era-no-burn", &params, &mut ops)
}

/// B2 (c): per-miner waiver — each operator's first
/// `free_solutions` solutions cost no burn. No bootstrap epoch.
/// Payout path: settled rewards -> spendable balance. The first
/// miner starts with a zero balance.
pub fn per_miner_waiver(free_solutions: u64) -> SimReport {
    let params = SimParams {
        epochs: 12,
        bootstrap_epochs: 0,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        free_solutions_per_operator: free_solutions,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0)];
    run_sim("per-miner-waiver", &params, &mut ops)
}

/// B2 (c) two-miner variant: the waiver is per identity, so a
/// second zero-balance miner gets its own free solutions.
pub fn per_miner_waiver_two_miners(free_solutions: u64) -> SimReport {
    let params = SimParams {
        epochs: 12,
        bootstrap_epochs: 0,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        free_solutions_per_operator: free_solutions,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0), Operator::new(1, 10_000, 0)];
    run_sim("per-miner-waiver-two-miners", &params, &mut ops)
}

/// Halving (B5, ADR-069–072 + proposal Part 1): the proposed
/// mainnet emission values — pool 14,384/day, halving interval
/// 730 epochs (2 years), burn 100/solution, verifier share 0%,
/// bootstrap 4 epochs, rewards -> spendable balance.
/// Genesis transient: one zero-balance first miner, 30 epochs.
/// The halving itself is far away (epoch 730); this scenario
/// checks the genesis under the real (small) pool: the first
/// miner must earn and keep earning after the bootstrap.
pub fn halving_genesis() -> SimReport {
    let params = SimParams {
        epochs: 30,
        epoch_reward_pool: 14_384,
        halving_interval_epochs: 730,
        verifier_share_bps: 0,
        bootstrap_epochs: 4,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 0)];
    run_sim("halving-genesis", &params, &mut ops)
}

/// Halving, two eras (1,470 epochs): one funded miner, so the
/// balance never binds and the run isolates the emission
/// dynamics — issued per era, burn share, difficulty. Era 0
/// (epochs 0–729, pool 14,384/day) vs era 1 (730–1,459, pool
/// 7,192/day). The funded balance is a modelling device, not a
/// mainnet fact: it removes the balance cap from the measurement.
pub fn halving_two_eras() -> SimReport {
    let params = SimParams {
        epochs: 1_470,
        epoch_reward_pool: 14_384,
        halving_interval_epochs: 730,
        verifier_share_bps: 0,
        bootstrap_epochs: 4,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 10_000_000)];
    run_sim("halving-two-eras", &params, &mut ops)
}

/// Halving, five eras (3,650 epochs, ~10 years): the burn
/// crossover. At the target rate (10 solutions/epoch) the
/// expected reward per solution is pool/10 — 1,438 in era 0,
/// 719 in era 1, 360 in era 2, 180 in era 3, and 90 in era 4,
/// BELOW the fixed burn of 100. Same funded miner as
/// `halving_two_eras`. NOTE: the simulator has no profitability
/// gate — the miner keeps solving at the target rate even when
/// the reward per solution drops below the burn, paying more
/// burn than it earns. The late-era numbers are therefore the
/// naive-miner bound: a rational miner would cut solutions (and
/// the reward per solution would rise, since the pool is split
/// among fewer points). The scenario measures where the
/// crossover happens and how fast the naive miner's balance
/// drains — it does not claim the network stalls.
pub fn halving_burn_crossover() -> SimReport {
    let params = SimParams {
        epochs: 3_650,
        epoch_reward_pool: 14_384,
        halving_interval_epochs: 730,
        verifier_share_bps: 0,
        bootstrap_epochs: 4,
        burn_per_solution: 100,
        payout: PayoutMode::Spendable,
        ..Default::default()
    };
    let mut ops = vec![Operator::new(0, 10_000, 10_000_000)];
    run_sim("halving-burn-crossover", &params, &mut ops)
}

/// All scenarios, in order, for the report binary.
pub fn all() -> Vec<SimReport> {
    vec![
        small_network(),
        medium_network(),
        large_network(),
        rapid_growth(),
        contraction(),
        high_burn_low_work(),
        high_work_low_balances(),
        collusion(),
        dispute_storm(),
        bootstrap_first_miner(),
        bootstrap_settlement_aware(4),
        pow_era_no_burn(6, false),
        pow_era_no_burn(6, true),
        per_miner_waiver(60),
        per_miner_waiver_two_miners(60),
        halving_genesis(),
        halving_two_eras(),
        halving_burn_crossover(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rewards_sum;
    use sicash_core::DISPUTE_WINDOW_EPOCHS;

    #[test]
    fn all_scenarios_reconcile_supply() {
        for report in all() {
            // Every settled epoch reconciles, and the distributed
            // total equals the issued total.
            assert_eq!(
                rewards_sum(&report),
                report.total_issued,
                "{}",
                report.scenario
            );
            for e in &report.epochs {
                // Settled epochs reconcile against the settled
                // epoch's own pool (halved, when halving); epochs
                // that settled nothing have pool 0.
                assert!(
                    (e.issued == 0 && e.unissued == 0 && e.pool == 0)
                        || e.issued + e.unissued == e.pool,
                    "{} epoch {}: supply does not reconcile",
                    report.scenario,
                    e.epoch
                );
            }
        }
    }

    #[test]
    fn high_burn_burner_earns_nothing() {
        let r = high_burn_low_work();
        assert_eq!(r.points_by_operator[5], 0);
        assert_eq!(r.rewards[5], 0);
        assert_eq!(r.total_voluntary_burned, 5_000 * 30);
        // The miners still earn: burn is a cost, not a reward.
        assert!(r.total_issued > 0);
    }

    #[test]
    fn low_balances_cap_solutions_and_loosen_difficulty() {
        let r = high_work_low_balances();
        // Each operator holds 300 tokens at burn 100/solution:
        // at most 3 solutions each before the balance is gone.
        assert!(r.total_points <= 15, "points: {}", r.total_points);
        // With solutions below target the difficulty loosens back
        // to the floor.
        assert_eq!(r.final_difficulty_bits, 8);
    }

    #[test]
    fn collusion_concentrates_but_copies_earn_nothing() {
        let r = collusion();
        assert_eq!(r.total_copies_rejected, 50 * 60);
        // The 5 group members solve the group's 100 demand tasks
        // per epoch on top of their puzzle share: they earn far
        // more than their 10% power share — the concentration the
        // point rule cannot prevent (self-solving is legitimate
        // work under ADR-021; the protocol cannot tell a
        // requester solving its own task from anyone else).
        let group_points: u64 = r.points_by_operator.iter().take(5).sum();
        let total = r.total_points;
        assert!(
            group_points * 2 > total,
            "group points {group_points} of {total}: the group takes the majority"
        );
        assert!(
            r.top1_reward_share_per_mille > 100,
            "top-1 share: {} per-mille",
            r.top1_reward_share_per_mille
        );
    }

    #[test]
    fn dispute_storm_pays_only_settled_points() {
        let r = dispute_storm();
        // Revocation is per-operator per-epoch with floor
        // division, so the total is at most the modelled 20% and
        // strictly positive (early epochs have large point counts).
        assert!(r.total_revoked_points > 0);
        assert!(r.total_revoked_points <= r.total_points * 200 / 1000);
        // The last epochs never settle (settlement delay), and
        // something was still issued for the settled ones.
        assert!(r.pending_points > 0, "the last epochs never settle");
        assert!(r.total_issued > 0);
    }

    #[test]
    fn growth_and_contraction_track_participation() {
        let g = rapid_growth();
        assert!(g.epochs[10].total_solutions >= 80, "spike after x10");
        assert!((5..=20).contains(&g.epochs[15].total_solutions));
        assert!(g.final_difficulty_bits > 8);
        let c = contraction();
        // After the /10 at epoch 20 the rate collapses, then the
        // difficulty loosens toward the new equilibrium (~13-14
        // bits for the contracted power), well below the growth
        // peak (~17 bits) and above the floor.
        assert!(c.epochs[20].total_solutions < 10);
        assert!((12..=15).contains(&c.final_difficulty_bits));
        assert!(c.final_difficulty_bits < g.final_difficulty_bits);
    }

    #[test]
    fn large_network_stays_near_target_rate() {
        // 500 operators x ~30k hashes = ~15M hashes/epoch; the
        // puzzle difficulty must rise until ~10 puzzle solutions
        // per epoch. Demand (100/epoch) rides on top and does NOT
        // move the difficulty (ADR-025): the total stays near
        // 110, with puzzles near target.
        let r = large_network();
        let late: Vec<u64> = r.epochs[50..].iter().map(|e| e.puzzle_solutions).collect();
        let avg = late.iter().sum::<u64>() / late.len() as u64;
        assert!((5..=25).contains(&avg), "late puzzle average: {avg}");
        let late_total: Vec<u64> = r.epochs[50..].iter().map(|e| e.total_solutions).collect();
        let total_avg = late_total.iter().sum::<u64>() / late_total.len() as u64;
        assert!((90..=130).contains(&total_avg), "late total: {total_avg}");
        // Difficulty rose to the equilibrium for the power
        // (~20 bits) and did NOT peg at the cap.
        assert!((15..=25).contains(&r.final_difficulty_bits));
        // Rewards spread across hundreds of operators.
        assert!(r.top1_reward_share_per_mille < 50);
    }

    #[test]
    fn bootstrap_first_miner_is_paid() {
        let r = bootstrap_first_miner();
        assert!(r.epochs[0].total_solutions > 0);
        assert_eq!(r.epochs[0].burned, 0);
        assert_eq!(r.epochs[1].total_solutions, 0);
        assert!(r.total_issued > 0);
    }

    #[test]
    fn bootstrap_settlement_aware_minimum_length() {
        // B2 (a): sweep N=1..=8; the first N with no stall in
        // epochs N, N+1, N+2 (a stall is an epoch with zero
        // solutions).
        let mut minimum: Option<u64> = None;
        for n in 1..=8u64 {
            let r = bootstrap_settlement_aware(n);
            let no_stall = (n..=n + 2).all(|e| r.epochs[e as usize].total_solutions > 0);
            if no_stall {
                minimum = Some(n);
                break;
            }
        }
        let minimum = minimum.expect("some N in 1..=8 must avoid a stall");
        // Epoch 0 settles at the end of epoch
        // DISPUTE_WINDOW_EPOCHS + 1, so its rewards are spendable
        // from the next epoch; the bootstrap must cover exactly
        // that long.
        assert_eq!(
            minimum,
            DISPUTE_WINDOW_EPOCHS + 2,
            "measured minimum N: {minimum}"
        );

        // One epoch shorter: epoch N stalls (balance still zero)
        // and epoch N+1 resumes (epoch 0's rewards settled at the
        // end of epoch N).
        let short = bootstrap_settlement_aware(minimum - 1);
        assert_eq!(
            short.epochs[(minimum - 1) as usize].total_solutions,
            0,
            "N = minimum - 1 must stall in epoch N"
        );
        assert!(
            short.epochs[minimum as usize].total_solutions > 0,
            "N = minimum - 1 must resume in epoch N+1"
        );

        // Closing equation for the minimum-N run (initial
        // balances and bonded are both 0).
        let r = bootstrap_settlement_aware(minimum);
        assert_eq!(
            r.total_issued,
            r.final_balances[0]
                + r.final_bonded[0]
                + r.total_burned
                + r.total_voluntary_burned,
            "closing equation: issued {} != balances {} + bonded {} + burned {} + voluntary {}",
            r.total_issued,
            r.final_balances[0],
            r.final_bonded[0],
            r.total_burned,
            r.total_voluntary_burned
        );
        assert!(r.epochs[0].total_solutions > 0);
        assert_eq!(r.epochs[0].burned, 0);
        assert!(r.total_issued > 0);
    }

    #[test]
    fn pow_era_strands_miner_without_spendable_path() {
        // B2 (b1): no burn during the PoW era (epochs 0..5), burn
        // starts at the transition (epoch 6). Rewards auto-bond
        // (ADR-064), so the miner holds stake but no spendable
        // balance — and with burn payable from spendable only, it
        // cannot pay for a single further solution.
        let r = pow_era_no_burn(6, false);
        for e in 0..6 {
            assert!(
                r.epochs[e].total_solutions > 0,
                "epoch {e}: the miner must earn in the PoW era"
            );
        }
        assert!(r.total_issued > 0, "PoW-era rewards must be paid");
        for e in 6..=8 {
            assert_eq!(
                r.epochs[e].total_solutions, 0,
                "epoch {e}: stranded after the transition"
            );
        }
        assert_eq!(r.final_balances[0], 0, "no spendable balance");
        assert!(r.final_bonded[0] > 0, "rewards auto-bonded");
        // Closing equation (initial balances and bonded are 0).
        assert_eq!(
            r.total_issued,
            r.final_balances[0] + r.final_bonded[0] + r.total_burned + r.total_voluntary_burned,
            "closing equation must hold"
        );
        // Threshold branch: cumulative issued reaches the sample
        // threshold S = 2,000,000 at epoch 4 — epoch 0 settles
        // during epoch 3 (1,000,000) and epoch 1 during epoch 4.
        let mut cumulative = 0u64;
        let mut crossing: Option<u64> = None;
        for e in &r.epochs {
            cumulative += e.issued;
            if crossing.is_none() && cumulative >= 2_000_000 {
                crossing = Some(e.epoch);
            }
        }
        assert_eq!(crossing, Some(4), "cumulative issued: {cumulative}");
    }

    #[test]
    fn pow_era_burn_from_bonded_lets_miner_keep_earning() {
        // B2 (b2): the fix variant — burn may be paid from bonded
        // stake, so the auto-bonded PoW-era rewards fund the
        // post-transition burn and the miner keeps earning.
        let r2 = pow_era_no_burn(6, true);
        let r1 = pow_era_no_burn(6, false);
        for e in 6..=8 {
            assert!(
                r2.epochs[e].total_solutions > 0,
                "epoch {e}: the miner must keep earning"
            );
        }
        assert!(r2.total_burned > 0, "burn is actually paid");
        // Burn consumes bonded stake — checked WITHIN the b2 run:
        // bonded falls short of everything issued by exactly the
        // amount burned. (The naive cross-run comparison — b2
        // bonded < b1 bonded — is arithmetically false: keeping
        // the miner earning issues 3,000,000 MORE rewards, which
        // dwarfs the 6,000 burned. The fix working NECESSARILY
        // raises bonded under these parameters.)
        assert_eq!(
            r2.final_bonded[0] + r2.total_burned,
            r2.total_issued,
            "bonded + burned must equal issued (balances are 0)"
        );
        assert!(
            r2.final_bonded[0] < r2.total_issued,
            "burned {} of the {} issued, bonded is {}",
            r2.total_burned,
            r2.total_issued,
            r2.final_bonded[0]
        );
        // Measured cross-run numbers, pinned: the fix raises
        // bonded because it keeps the miner earning.
        assert_eq!(r2.total_issued, 9_000_000);
        assert_eq!(r1.total_issued, 6_000_000);
        assert_eq!(r2.total_burned, 6_000);
        assert_eq!(r2.final_bonded[0], 8_994_000);
        assert_eq!(r1.final_bonded[0], 6_000_000);
        // Closing equation (initial balances and bonded are 0).
        assert_eq!(
            r2.total_issued,
            r2.final_balances[0]
                + r2.final_bonded[0]
                + r2.total_burned
                + r2.total_voluntary_burned,
            "closing equation must hold"
        );
    }

    #[test]
    fn per_miner_waiver_minimum_free_solutions() {
        // B2 (c): sweep the per-miner free-solution quota. "No
        // stall" means every epoch 0..11 has at least one
        // solution. The miner starts with a zero balance, so the
        // only solutions it can afford before its first reward
        // settles (epoch 0 settles during epoch 3, credited at
        // the end of epoch 3, available from epoch 4) are the
        // free ones.
        let grid = [0, 10, 20, 40, 60, 80, 100, 120, 160];
        let mut minimum: Option<u64> = None;
        for n in grid {
            let r = per_miner_waiver(n);
            let stalled = r.epochs.iter().any(|e| e.total_solutions == 0);
            if !stalled && minimum.is_none() {
                minimum = Some(n);
            }
        }
        let n_min = minimum.expect("no N in the sweep grid gives no stall — extend the grid");
        assert!(n_min < 200, "minimum N {n_min} is implausibly large");
        // The grid minimum must be the true minimum: one fewer
        // free solution must stall somewhere (the quota has to
        // cover epochs 0..3, since the epoch-0 reward only lands
        // at the end of epoch 3).
        if n_min > 0 {
            let r_below = per_miner_waiver(n_min - 1);
            assert!(
                r_below.epochs.iter().any(|e| e.total_solutions == 0),
                "N={} must stall somewhere, else the minimum is lower",
                n_min - 1
            );
        }
        // N=0 stalls from epoch 0: no balance, no free
        // solutions, burn binds immediately.
        let r0 = per_miner_waiver(0);
        assert!(
            r0.epochs.iter().all(|e| e.total_solutions == 0),
            "N=0 must stall every epoch"
        );
        assert_eq!(r0.total_issued, 0, "N=0: nothing solved, nothing issued");
        // Closing equation for the minimum-N run (initial
        // balances and bonded are 0): total_issued ==
        // final_balances[0] + final_bonded[0] + total_burned +
        // total_voluntary_burned.
        let r = per_miner_waiver(n_min);
        assert!(r.total_issued > 0, "minimum-N run must issue rewards");
        assert_eq!(
            r.total_issued,
            r.final_balances[0] + r.final_bonded[0] + r.total_burned + r.total_voluntary_burned,
            "closing equation fails: issued {} vs balances {} + bonded {} + burned {} + voluntary {}",
            r.total_issued,
            r.final_balances[0],
            r.final_bonded[0],
            r.total_burned,
            r.total_voluntary_burned
        );
        assert_eq!(r.final_bonded[0], 0, "Spendable payout never bonds");
    }

    #[test]
    fn per_miner_waiver_binds_after_quota() {
        // B2 (c): small quota — the miner solves in epoch 0 on
        // free solutions, then stalls before its first reward
        // settles (epoch 0 settles during epoch 3, credited at
        // the end of epoch 3), showing the burn binds again
        // once the quota is used.
        let r = per_miner_waiver(10);
        assert!(r.epochs[0].total_solutions > 0, "epoch 0 must solve on free solutions");
        assert_eq!(r.epochs[0].burned, 0, "epoch 0 solutions are free");
        let stalled_early = r.epochs[1..4]
            .iter()
            .any(|e| e.total_solutions == 0);
        assert!(
            stalled_early,
            "expected at least one stalled epoch in 1..3 after the quota is used; per-epoch solutions: {:?}",
            r.epochs.iter().map(|e| e.total_solutions).collect::<Vec<_>>()
        );
        // Recovery: once the epoch-0 reward settles (credited
        // end of epoch 3), the miner can pay burn again.
        assert!(
            r.epochs[4..].iter().any(|e| e.total_solutions > 0),
            "miner must resume solving after the first settlement"
        );
    }

    /// Reward per point for one era of a halving report: the
    /// issued rewards that settle era `era`'s epochs, divided by
    /// that era's points. Epoch `e` settles at `e + 3` (dispute
    /// window 2), so the issued amounts are read 3 epochs later.
    fn halving_era_reward_per_point(r: &SimReport, era: u64) -> f64 {
        let start = era * 730;
        let end = (era + 1) * 730;
        let points: u64 = r.epochs[start as usize..end as usize]
            .iter()
            .map(|e| e.points)
            .sum();
        let issued: u64 = r.epochs[(start + 3) as usize..(end + 3).min(r.epochs.len() as u64) as usize]
            .iter()
            .map(|e| e.issued)
            .sum();
        issued as f64 / points as f64
    }

    #[test]
    fn halving_genesis_first_miner_earns() {
        // Proposal values, real (small) pool: the first miner
        // starts at zero, earns through the 4-epoch bootstrap,
        // and never stalls afterwards.
        let r = halving_genesis();
        assert!(r.epochs[0].total_solutions > 0);
        assert_eq!(r.epochs[0].burned, 0);
        for e in 4..30 {
            assert!(
                r.epochs[e].total_solutions > 0,
                "epoch {e} must not stall after the bootstrap"
            );
        }
        assert!(r.total_issued > 0);
        // Closing equation (initial balances and bonded are 0).
        assert_eq!(
            r.total_issued,
            r.final_balances[0] + r.final_bonded[0] + r.total_burned + r.total_voluntary_burned,
            "closing equation must hold"
        );
    }

    #[test]
    fn halving_two_eras_halves_issuance() {
        let r = halving_two_eras();
        // The settled epoch's pool is recorded per epoch: era 0
        // pays 14,384/day, era 1 pays 7,192/day.
        assert_eq!(r.epochs[3].pool, 14_384, "epoch 0 settles at epoch 3");
        assert_eq!(r.epochs[733].pool, 7_192, "epoch 730 settles at epoch 733");
        // Issued per era (settlement-shifted sums): era 1 is
        // half of era 0, within 5% (solution counts vary a little
        // around the target rate).
        let era0: u64 = r.epochs[3..732].iter().map(|e| e.issued).sum();
        let era1: u64 = r.epochs[733..1462].iter().map(|e| e.issued).sum();
        let ratio = era1 as f64 / era0 as f64;
        assert!(
            (0.45..=0.55).contains(&ratio),
            "era1/era0 issued ratio {ratio}: era0 {era0}, era1 {era1}"
        );
        // The difficulty stays near the target rate across the
        // halving: the pool halves, the solution rate does not.
        let late0: u64 = r.epochs[700..730].iter().map(|e| e.total_solutions).sum::<u64>() / 30;
        let late1: u64 = r.epochs[1430..1460].iter().map(|e| e.total_solutions).sum::<u64>() / 30;
        assert!((5..=20).contains(&late0), "era-0 late rate: {late0}");
        assert!((5..=20).contains(&late1), "era-1 late rate: {late1}");
    }

    #[test]
    fn halving_burn_crossover_is_era_4() {
        // At the target rate the expected reward per solution is
        // pool/10: era 3 pays ~180 (above the burn of 100), era
        // 4 pays ~90 (below it). The crossover is era 4, epoch
        // 2,920 — about 8 years in.
        let r = halving_burn_crossover();
        let era3 = halving_era_reward_per_point(&r, 3);
        let era4 = halving_era_reward_per_point(&r, 4);
        assert!(
            era3 > 100.0,
            "era-3 reward/point {era3} must still beat the burn of 100"
        );
        assert!(
            era4 < 100.0,
            "era-4 reward/point {era4} must fall below the burn of 100"
        );
        // The simulator has no profitability gate, so the miner
        // keeps solving in era 4 — and pays more burn than it
        // earns there. Era 4's net is negative (issued < burned),
        // while era 3's net is still positive. The drain is
        // small against the balance accumulated in eras 0–3
        // (~16.7M net), so the funded miner does NOT go broke in
        // era 4 — the crossover is a margin squeeze, not a death:
        // a rational miner would cut solutions, which raises the
        // reward per solution (the pool splits among fewer
        // points) until solving pays again.
        assert!(
            r.epochs[3000].total_solutions > 0,
            "naive miner still solves in era 4 (no profitability gate)"
        );
        let era_net = |era: u64| -> (u64, u64) {
            let start = (era * 730) as usize;
            let end = ((era + 1) * 730) as usize;
            let issued: u64 = r.epochs[start + 3..(end + 3).min(r.epochs.len())]
                .iter()
                .map(|e| e.issued)
                .sum();
            let burned: u64 = r.epochs[start..end].iter().map(|e| e.burned).sum();
            (issued, burned)
        };
        let (issued3, burned3) = era_net(3);
        let (issued4, burned4) = era_net(4);
        assert!(
            issued3 > burned3,
            "era 3 must still profit: issued {issued3} vs burned {burned3}"
        );
        assert!(
            issued4 < burned4,
            "era 4 must lose for the naive miner: issued {issued4} vs burned {burned4}"
        );
    }

    #[test]
    fn per_miner_waiver_is_per_identity() {
        // B2 (c): the waiver is per identity — a second
        // zero-balance miner gets its own free solutions. Both
        // must earn points and rewards, which is also the Sybil
        // multiplication: k identities -> k x N free solutions.
        let r = per_miner_waiver_two_miners(60);
        assert!(r.points_by_operator[0] > 0, "miner 0 must earn points");
        assert!(r.points_by_operator[1] > 0, "miner 1 must earn points");
        assert!(r.rewards[0] > 0, "miner 0 must earn rewards");
        assert!(r.rewards[1] > 0, "miner 1 must earn rewards");
    }
}
