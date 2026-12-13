//! The PoW-mining → BFT-PoS transition trigger (Phase 12,
//! ADR-063 / ADR-080).
//!
//! The chain starts in PoW mining mode and switches to BFT PoS
//! when bonded stake reaches `S` OR the height reaches `H`,
//! whichever comes first (hybrid trigger). The trigger is
//! evaluated on-chain — from bonded stake and height only, never
//! from wall-clock time — so every honest node computes the same
//! transition height.
//!
//! This module is pure evaluation only: it takes the values it
//! needs as arguments and returns decisions. It does not touch
//! the engine or the validator set, and it does not persist
//! anything. Wiring it in (evaluating once per height, latching
//! the result, capping the initial set) is the coordinator's
//! integration step — see the hook note in the module docs of
//! [`evaluate_transition_from`].

use sicash_core::{ValidatorRecord, ValidatorStatus};

use crate::validator_set::ValidatorSet;
use crate::Validator;

/// Bonded-stake threshold `S` (ADR-080): the transition fires
/// when total bonded stake reaches this many SICASH.
pub const TRANSITION_STAKE_THRESHOLD: u128 = 100_000;

/// Height threshold `H` (ADR-080): the transition fires when the
/// chain reaches this height, even if bonded stake is still below
/// `S`. 43,200 blocks at the 60 s block target (ADR-062) is 30
/// days of PoW mining.
pub const TRANSITION_HEIGHT: u64 = 43_200;

/// Cap on the initial PoS validator set (ADR-080): at most this
/// many validators carry over into PoS at the transition, chosen
/// by bonded stake (see [`select_initial_validators`]).
pub const INITIAL_VALIDATOR_CAP: usize = 100;

/// Which consensus mode the chain is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionState {
    /// Still in PoW mining mode: the transition has not fired.
    PowMining,
    /// The transition fired at this height: the first PoS height.
    /// `Transitioned` is the one-shot edge state returned by
    /// [`evaluate_transition_from`] when the previous state was
    /// [`TransitionState::PowMining`] and the trigger now fires;
    /// a node that has already recorded it moves to
    /// [`TransitionState::Pos`] for subsequent heights.
    Transitioned,
    /// In BFT PoS mode: the transition fired at an earlier height.
    Pos,
}

impl TransitionState {
    /// True while the chain is still in PoW mining mode.
    pub fn is_pow_mining(&self) -> bool {
        matches!(self, TransitionState::PowMining)
    }

    /// True once the chain is in PoS mode (first PoS height or
    /// later).
    pub fn is_pos(&self) -> bool {
        matches!(
            self,
            TransitionState::Transitioned | TransitionState::Pos
        )
    }

    /// True when the transition has fired (edge or steady state).
    pub fn has_transitioned(&self) -> bool {
        self.is_pos()
    }
}

/// Which arm of the hybrid trigger fired, for diagnostics and
/// for the transition record. When both arms fire at the same
/// height, [`TransitionTrigger::Stake`] is reported (the stake
/// arm is checked first); the outcome — transition — is the same
/// either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionTrigger {
    /// Total bonded stake reached [`TRANSITION_STAKE_THRESHOLD`].
    Stake,
    /// Height reached [`TRANSITION_HEIGHT`].
    Height,
}

/// Evaluate the transition trigger from the current on-chain
/// values: total bonded stake and height.
///
/// Returns [`TransitionState::Pos`] when `total_bonded_stake >=
/// TRANSITION_STAKE_THRESHOLD` OR `height >= TRANSITION_HEIGHT`,
/// and [`TransitionState::PowMining`] otherwise. Both arms are
/// inclusive: exactly 100,000 bonded at any height fires, and
/// exactly height 43,200 fires at any bonded stake.
///
/// This is a stateless predicate: it answers "has the trigger
/// fired at these values?" only. It does NOT latch — a later
/// fall in bonded stake (unbonding) below the threshold before
/// height 43,200 would make it return `PowMining` again. The
/// transition itself is a one-way latch (see
/// [`evaluate_transition_from`]); callers must persist the
/// [`TransitionState`] and use that function, not this one, to
/// decide the chain's mode across heights.
pub fn evaluate_transition(total_bonded_stake: u128, height: u64) -> TransitionState {
    if trigger_reason(total_bonded_stake, height).is_some() {
        TransitionState::Pos
    } else {
        TransitionState::PowMining
    }
}

/// Which arm of the trigger fired at these values, if any.
/// `Some(Stake)` when the stake threshold is met (checked
/// first, so it wins when both arms fire), `Some(Height)` when
/// only the height threshold is met, `None` when neither fires.
pub fn trigger_reason(total_bonded_stake: u128, height: u64) -> Option<TransitionTrigger> {
    if total_bonded_stake >= TRANSITION_STAKE_THRESHOLD {
        Some(TransitionTrigger::Stake)
    } else if height >= TRANSITION_HEIGHT {
        Some(TransitionTrigger::Height)
    } else {
        None
    }
}

/// Evaluate the transition given the chain's previous state.
///
/// This is the function the chain should call once per height,
/// with the persisted previous [`TransitionState`]:
///
/// - `PowMining` + trigger fires → [`TransitionState::Transitioned`]
///   (the first PoS height; build the capped initial set now).
/// - `PowMining` + trigger not fired → [`TransitionState::PowMining`].
/// - `Transitioned` or `Pos` → [`TransitionState::Pos`],
///   regardless of the current values: the transition is a
///   one-way latch and never reverts to PoW mining mode, even if
///   bonded stake later falls below the threshold (e.g. through
///   unbonding) before height 43,200.
///
/// HOOK (for the coordinator — NOT wired here): the engine
/// (`Engine::advance_height` in `engine.rs`) currently takes a
/// prebuilt `ValidatorSet` and has no notion of mode, and the
/// chain state holds no `TransitionState`. Integration needs:
/// (1) a persisted `TransitionState` (chain-state field or
/// block-header flag) evaluated once per height from
/// `State::total_bonded_stake()` and the new height, via this
/// function; (2) at the `Transitioned` height, the validator
/// set must be built with [`initial_validator_set`] (capped)
/// instead of `ValidatorSet::from_state`; (3) the engine (or
/// its caller) must know the mode so PoW block production
/// stops and BFT finality takes over at the transition height.
pub fn evaluate_transition_from(
    previous: TransitionState,
    total_bonded_stake: u128,
    height: u64,
) -> TransitionState {
    evaluate_transition_from_thresholds(
        previous,
        total_bonded_stake,
        height,
        TRANSITION_STAKE_THRESHOLD,
        TRANSITION_HEIGHT,
    )
}

/// Evaluate the transition against EXPLICIT thresholds (Phase
/// 13 integration fix): the same latch as
/// [`evaluate_transition_from`], but the stake/height arms use
/// the thresholds the caller supplies instead of the decided
/// constants. `Engine::mode_for_height` calls this with the
/// thresholds from the pre-block `State` (genesis-plumbed, so a
/// chain with custom thresholds — e.g. the Phase 13 testnet's
/// S = 100 / H = 200 — fires in the engine exactly where it
/// fires in core, `State::transition_fires_at`). The constants
/// version above is the decided-values convenience for the
/// consensus crate's own tests and for chains on the decided
/// genesis; it must NOT be used to derive the mode of a state
/// whose thresholds may differ, or the engine and the node
/// disagree on the mode and — once difficulty rises above 1 —
/// the engine rejects the first PoS blocks and the chain stalls
/// after the transition.
pub fn evaluate_transition_from_thresholds(
    previous: TransitionState,
    total_bonded_stake: u128,
    height: u64,
    stake_threshold: u128,
    height_threshold: u64,
) -> TransitionState {
    match previous {
        TransitionState::PowMining => {
            if total_bonded_stake >= stake_threshold || height >= height_threshold {
                TransitionState::Transitioned
            } else {
                TransitionState::PowMining
            }
        }
        // Latched: once transitioned, always PoS.
        TransitionState::Transitioned | TransitionState::Pos => TransitionState::Pos,
    }
}

/// Select the validator set for `height` from the pre-block
/// state (Phase 13, contract §5; the node calls this in
/// `apply_block_and_advance` — the single funnel: replay +
/// live — and at `open()`).
///
/// - The trigger fires at `height` (from the pre-block state,
///   [`State::transition_fires_at`]) OR the state already
///   transitioned at or before `height` → the capped initial
///   PoS set ([`initial_validator_set`], top-100, ADR-085).
/// - Otherwise → [`ValidatorSet::from_state`] (the current
///   bonded set, uncapped).
///
/// Cap persistence is OPEN (do not decide here): this helper
/// applies the capped set at every height `>=
/// transition_height` (the contract's literal rule), which is
/// identical to `from_state` whenever at most 100 validators
/// are bonded. Whether the cap should persist long-term or
/// later heights should re-admit via `from_state` is undecided.
pub fn validator_set_for_height(state: &sicash_core::State, height: u64) -> ValidatorSet {
    let transitioned = state
        .transition_height
        .map_or(false, |t| height >= t);
    if transitioned || state.transition_fires_at(height) {
        let records: Vec<ValidatorRecord> = state.validators.values().cloned().collect();
        initial_validator_set(&records, state.current_epoch)
    } else {
        ValidatorSet::from_state(state)
    }
}

/// Total bonded stake across validator records: the sum of
/// `bonded_stake` over all records. Records with no bonded stake
/// (`Unbonding` / `Unbonded` status) contribute zero, so this
/// matches `State::total_bonded_stake()` for the same records.
/// Saturating addition: the sum cannot overflow `u128` in
/// practice, and a saturating sum degrades to the maximum
/// instead of panicking on a corrupt input.
pub fn total_bonded_stake(records: &[ValidatorRecord]) -> u128 {
    records
        .iter()
        .fold(0u128, |acc, r| acc.saturating_add(r.bonded_stake.0))
}

/// Select the initial PoS validator set at the transition:
/// the top [`INITIAL_VALIDATOR_CAP`] validators by bonded stake.
///
/// Admission follows `ValidatorSet::from_records`: only records
/// whose status is `Bonded` are admitted (a `Bonded` record with
/// a pending partial unbond contributes its remaining bonded
/// stake; `Unbonding` / `Unbonded` records hold no voting power
/// and are excluded).
///
/// Ordering (the returned order is selection order, highest
/// stake first):
/// 1. higher bonded stake first;
/// 2. ties broken deterministically by ascending address bytes
///    (lowest address first), so every node selects the same
///    set from the same records regardless of input order.
///
/// Returns at most [`INITIAL_VALIDATOR_CAP`] validators; fewer
/// when fewer than the cap are bonded. The returned `Vec` is in
/// selection order, NOT the `ValidatorSet` address order — use
/// [`initial_validator_set`] when the engine's canonical
/// address-ordered set is needed.
pub fn select_initial_validators(records: &[ValidatorRecord]) -> Vec<Validator> {
    let mut validators: Vec<Validator> = records
        .iter()
        .filter(|r| r.status() == ValidatorStatus::Bonded)
        .map(Validator::from)
        .collect();
    // Highest stake first; ties by ascending address.
    validators.sort_by(|a, b| {
        b.bonded_stake
            .0
            .cmp(&a.bonded_stake.0)
            .then_with(|| a.address.0.cmp(&b.address.0))
    });
    validators.truncate(INITIAL_VALIDATOR_CAP);
    validators
}

/// Build the capped initial PoS validator set at the transition
/// height: the top [`INITIAL_VALIDATOR_CAP`] bonded validators
/// (see [`select_initial_validators`]), as a canonical
/// `ValidatorSet` in address order at `epoch` (the state's real
/// current epoch — the ADR-027 evidence window is computed from
/// it, so it must never be hard-coded).
///
/// The cap limits VOTING membership only (C5): the set carries
/// the evidence bookkeeping for every record, selected or not —
/// `unbonding` holds every record with locked unbonding stake
/// (a fully-unbonding validator never enters the selection, but
/// its evidence window must survive the transition), and
/// `bonded_locked` holds every bonded address (a cap-evicted
/// validator's bonded stake is still slashable). At or under
/// the cap this is identical to
/// `ValidatorSet::from_records_at(records, epoch)`.
pub fn initial_validator_set(records: &[ValidatorRecord], epoch: u64) -> ValidatorSet {
    let mut selected: Vec<ValidatorRecord> = records
        .iter()
        .filter(|r| r.status() == ValidatorStatus::Bonded)
        .cloned()
        .collect();
    selected.sort_by(|a, b| {
        b.bonded_stake
            .0
            .cmp(&a.bonded_stake.0)
            .then_with(|| a.address.0.cmp(&b.address.0))
    });
    selected.truncate(INITIAL_VALIDATOR_CAP);
    // Start from the uncapped construction over ALL records so
    // the unbonding map, the locked-bonded set, and the epoch
    // are complete, then cap the voting membership to the
    // selection (address order, as `ValidatorSet` requires).
    let mut set = ValidatorSet::from_records_at(records, epoch);
    let selected_addresses: std::collections::BTreeSet<_> =
        selected.iter().map(|r| r.address).collect();
    set.validators
        .retain(|v| selected_addresses.contains(&v.address));
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use sicash_core::{Address, Amount};

    /// An address encoding `i` in its first 16 bytes (big-endian),
    /// so distinct `i` give distinct, totally-ordered addresses.
    fn addr(i: u128) -> Address {
        let mut bytes = [0u8; 32];
        bytes[..16].copy_from_slice(&i.to_be_bytes());
        Address(bytes)
    }

    fn record(i: u128, bonded: u128) -> ValidatorRecord {
        let mut rec = ValidatorRecord::new(addr(i), [0xAA; 32], 0);
        rec.bonded_stake = Amount(bonded);
        rec
    }

    #[test]
    fn trigger_fires_on_stake() {
        // Exactly the threshold, at a low height: fires.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD, 1),
            TransitionState::Pos
        );
        // Above the threshold, at height 0: fires.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD + 1, 0),
            TransitionState::Pos
        );
        assert_eq!(
            trigger_reason(TRANSITION_STAKE_THRESHOLD, 1),
            Some(TransitionTrigger::Stake)
        );
    }

    #[test]
    fn trigger_fires_on_height() {
        // Exactly the height threshold, with almost no bonded
        // stake: fires.
        assert_eq!(
            evaluate_transition(0, TRANSITION_HEIGHT),
            TransitionState::Pos
        );
        assert_eq!(
            evaluate_transition(1, TRANSITION_HEIGHT + 1),
            TransitionState::Pos
        );
        assert_eq!(
            trigger_reason(0, TRANSITION_HEIGHT),
            Some(TransitionTrigger::Height)
        );
    }

    #[test]
    fn trigger_does_not_fire_early() {
        // One unit below on BOTH arms: still PoW mining.
        assert_eq!(
            evaluate_transition(
                TRANSITION_STAKE_THRESHOLD - 1,
                TRANSITION_HEIGHT - 1
            ),
            TransitionState::PowMining
        );
        assert_eq!(
            trigger_reason(
                TRANSITION_STAKE_THRESHOLD - 1,
                TRANSITION_HEIGHT - 1
            ),
            None
        );
        // One arm just below and the other far below: no fire.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD - 1, 0),
            TransitionState::PowMining
        );
        assert_eq!(
            evaluate_transition(0, TRANSITION_HEIGHT - 1),
            TransitionState::PowMining
        );
    }

    #[test]
    fn trigger_fires_on_exact_boundary_values() {
        // Both arms exactly at their boundary: fires.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD, TRANSITION_HEIGHT),
            TransitionState::Pos
        );
        // Stake arm at its boundary, height at its boundary minus
        // one: fires on stake alone.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD, TRANSITION_HEIGHT - 1),
            TransitionState::Pos
        );
        // Height arm at its boundary, stake one below: fires on
        // height alone.
        assert_eq!(
            evaluate_transition(TRANSITION_STAKE_THRESHOLD - 1, TRANSITION_HEIGHT),
            TransitionState::Pos
        );
        // Both arms report Stake when both fire (checked first).
        assert_eq!(
            trigger_reason(TRANSITION_STAKE_THRESHOLD, TRANSITION_HEIGHT),
            Some(TransitionTrigger::Stake)
        );
    }

    #[test]
    fn transition_edge_and_latch() {
        // PowMining + trigger fires -> Transitioned (edge).
        assert_eq!(
            evaluate_transition_from(
                TransitionState::PowMining,
                TRANSITION_STAKE_THRESHOLD,
                1
            ),
            TransitionState::Transitioned
        );
        // PowMining + no trigger -> stays PowMining.
        assert_eq!(
            evaluate_transition_from(TransitionState::PowMining, 0, 0),
            TransitionState::PowMining
        );
        // Transitioned -> Pos on the next height, even if the
        // trigger values have fallen away (one-way latch).
        assert_eq!(
            evaluate_transition_from(TransitionState::Transitioned, 0, 0),
            TransitionState::Pos
        );
        // Pos stays Pos even with zero stake and height 0.
        assert_eq!(
            evaluate_transition_from(TransitionState::Pos, 0, 0),
            TransitionState::Pos
        );
        // State predicates.
        assert!(TransitionState::PowMining.is_pow_mining());
        assert!(!TransitionState::PowMining.is_pos());
        assert!(TransitionState::Transitioned.is_pos());
        assert!(TransitionState::Pos.is_pos());
        assert!(TransitionState::Pos.has_transitioned());
        assert!(!TransitionState::PowMining.has_transitioned());
    }

    #[test]
    fn total_bonded_stake_sums_bonded_only() {
        let mut unbonding = record(9, 0);
        unbonding.unbonding_stake = Amount(500);
        unbonding.unbonding_complete_epoch = Some(2);
        let records = vec![record(1, 100), record(2, 200), unbonding];
        assert_eq!(total_bonded_stake(&records), 300);
        assert_eq!(total_bonded_stake(&[]), 0);
    }

    #[test]
    fn cap_selects_exactly_100_from_150_and_keeps_top_100() {
        // 150 bonded records with stakes 1..=150.
        let records: Vec<ValidatorRecord> =
            (0..150u128).map(|i| record(i, i + 1)).collect();
        let selected = select_initial_validators(&records);
        assert_eq!(selected.len(), INITIAL_VALIDATOR_CAP);
        assert_eq!(selected.len(), 100);
        // Top 100 by stake: stakes 51..=150, highest first.
        assert_eq!(selected[0].bonded_stake, Amount(150));
        assert_eq!(selected[99].bonded_stake, Amount(51));
        let stakes: Vec<u128> = selected.iter().map(|v| v.bonded_stake.0).collect();
        assert!(stakes.windows(2).all(|w| w[0] > w[1]));
        for s in 51..=150u128 {
            assert!(stakes.contains(&s), "stake {s} must be selected");
        }
        for s in 1..=50u128 {
            assert!(!stakes.contains(&s), "stake {s} must be cut by the cap");
        }
        // The canonical set built from the same records agrees.
        let set = initial_validator_set(&records, 0);
        assert_eq!(set.validators.len(), 100);
        assert_eq!(set.total_power(), (51..=150u128).sum());
        // Address-ordered, as ValidatorSet requires.
        assert!(set
            .validators
            .windows(2)
            .all(|w| w[0].address <= w[1].address));
    }

    #[test]
    fn cap_excludes_non_bonded_records() {
        // 105 bonded records plus unbonding/unbonded records with
        // large unbonding stakes: only Bonded records can be
        // selected, and the cap still binds at 100.
        let mut records: Vec<ValidatorRecord> =
            (0..105u128).map(|i| record(i, i + 1)).collect();
        let mut unbonding = record(200, 0);
        unbonding.unbonding_stake = Amount(1_000_000);
        unbonding.unbonding_complete_epoch = Some(2);
        records.push(unbonding);
        records.push(record(201, 0)); // Unbonded, zero stake.
        let selected = select_initial_validators(&records);
        assert_eq!(selected.len(), 100);
        assert_eq!(selected[0].bonded_stake, Amount(105));
        assert_eq!(selected[99].bonded_stake, Amount(6));
        assert!(!selected.iter().any(|v| v.address == addr(200)));
        assert!(!selected.iter().any(|v| v.address == addr(201)));
    }

    #[test]
    fn cap_is_deterministic_under_ties() {
        // 150 records, ALL with the same bonded stake: the
        // tie-break (ascending address) must pick the same 100
        // regardless of input order.
        let records: Vec<ValidatorRecord> =
            (0..150u128).map(|i| record(i, 1_000)).collect();
        let forward = select_initial_validators(&records);
        assert_eq!(forward.len(), 100);
        // Lowest 100 addresses win the tie-break.
        assert_eq!(forward[0].address, addr(0));
        assert_eq!(forward[99].address, addr(99));
        // Reversed input gives the identical selection.
        let mut reversed = records.clone();
        reversed.reverse();
        let backward = select_initial_validators(&reversed);
        assert_eq!(forward, backward);
        // The canonical set agrees too.
        assert_eq!(
            initial_validator_set(&records, 0),
            initial_validator_set(&reversed, 0)
        );
    }

    #[test]
    fn validator_set_for_height_selects_capped_set_at_transition() {
        // 150 bonded records, stakes 1,000..=150,000 (total
        // 11,325,000 >= S): from_state would admit all 150,
        // the capped set admits the top 100.
        let records: Vec<ValidatorRecord> =
            (0..150u128).map(|i| record(i, (i + 1) * 1_000)).collect();
        let mut state = sicash_core::State::default();
        for r in &records {
            state.validators.insert(r.address, r.clone());
        }
        // The stake trigger fires at height 1 (bonded total
        // >= S): the capped top-100 set, highest stakes first
        // in selection order (the set itself is address-ordered).
        let set = validator_set_for_height(&state, 1);
        assert_eq!(set.validators.len(), 100);
        assert_eq!(set.total_power(), (51..=150u128).map(|i| i * 1_000).sum());
        // Below both triggers: the uncapped set. A small state
        // (3 validators, 30 bonded total) at a low height.
        let mut small = sicash_core::State::default();
        for r in (0..3u128).map(|i| record(i, (i + 1) * 10)) {
            small.validators.insert(r.address, r);
        }
        let set = validator_set_for_height(&small, 1);
        assert_eq!(set.validators.len(), 3);
        // Latched: once transition_height is set, later heights
        // stay on the capped branch even if bonded falls away.
        state.transition_height = Some(1);
        state.validators.clear();
        let set = validator_set_for_height(&state, 2);
        assert_eq!(set.validators.len(), 0);
    }

    #[test]
    fn cap_below_limit_selects_everyone() {
        // Fewer bonded validators than the cap: no one is cut.
        let records: Vec<ValidatorRecord> =
            (0..3u128).map(|i| record(i, (i + 1) * 10)).collect();
        let selected = select_initial_validators(&records);
        assert_eq!(selected.len(), 3);
        assert_eq!(selected[0].bonded_stake, Amount(30));
        assert_eq!(initial_validator_set(&records, 0).validators.len(), 3);
    }

    #[test]
    fn validator_set_for_height_stays_capped_after_transition() {
        // Pins the LANDED reading of contract §5 (see the fn
        // docs): once the state has transitioned, later heights
        // stay on the capped branch. 150 bonded records, stakes
        // 1,000..=150,000 — `from_state` would admit all 150.
        let records: Vec<ValidatorRecord> =
            (0..150u128).map(|i| record(i, (i + 1) * 1_000)).collect();
        let mut state = sicash_core::State::default();
        for r in &records {
            state.validators.insert(r.address, r.clone());
        }
        state.transition_height = Some(1);
        // Height 10, long after the transition: still the capped
        // top-100 (not the uncapped 150). Cap persistence itself
        // is OPEN — if the coordinator decides later heights use
        // `from_state`, this test changes with the decision.
        let set = validator_set_for_height(&state, 10);
        assert_eq!(set.validators.len(), 100);
        assert_eq!(set.total_power(), (51..=150u128).map(|i| i * 1_000).sum());
    }

    /// A state with exactly `bonded` total bonded stake (one
    /// record), default transition thresholds (S = 100,000,
    /// H = 43,200) — the decided values the consensus
    /// constants mirror.
    fn state_with_bonded(bonded: u128) -> sicash_core::State {
        let mut state = sicash_core::State::default();
        let rec = record(0, bonded);
        state.validators.insert(rec.address, rec);
        assert_eq!(state.total_bonded_stake().0, bonded);
        state
    }

    #[test]
    fn core_and_consensus_transition_agree() {
        // Cross-crate consistency (Phase 13, W2 brief item 6):
        // the core predicate (`State::transition_fires_at` /
        // the `apply_block` transition decision, W1) and the
        // consensus rule (`evaluate_transition_from`) MUST agree
        // on a matrix of (bonded, height) values, including the
        // boundaries (S−1/S, H−1/H) and the latch case (bonded
        // falling below S after the transition — core stays Pos,
        // consensus stays Pos). The matrix uses states with the
        // DEFAULT thresholds, which are the decided values the
        // consensus constants mirror; the custom-threshold case
        // below covers states whose genesis thresholds differ
        // (the engine derives the mode from the state's own
        // thresholds — Phase 13 integration fix).
        let totals = [
            0,
            TRANSITION_STAKE_THRESHOLD - 1,
            TRANSITION_STAKE_THRESHOLD,
            TRANSITION_STAKE_THRESHOLD + 1,
        ];
        let heights = [0, TRANSITION_HEIGHT - 1, TRANSITION_HEIGHT, TRANSITION_HEIGHT + 1];
        for bonded in totals {
            for height in heights {
                let state = state_with_bonded(bonded);
                assert_eq!(state.transition_height, None);
                let core_fires = state.transition_fires_at(height);
                let consensus = evaluate_transition_from(
                    TransitionState::PowMining,
                    bonded,
                    height,
                );
                assert_eq!(
                    core_fires,
                    consensus == TransitionState::Transitioned,
                    "bonded={bonded} height={height}: core fires={core_fires}, consensus={consensus:?}"
                );
                // The engine's own derivation (the pre-block
                // state + height) agrees with both.
                assert_eq!(
                    crate::engine::Engine::mode_for_height(&state, height),
                    consensus,
                    "bonded={bonded} height={height}: engine mode must equal the consensus evaluation"
                );
            }
        }
        // Latch case: the transition fired at height 5, then
        // bonded fell below S (unbonding) — the state is still
        // Pos at height 10 by its recorded `transition_height`,
        // and consensus stays Pos from its latched `Pos`
        // previous state, whatever the current values are.
        let mut latched = state_with_bonded(TRANSITION_STAKE_THRESHOLD - 1);
        latched.transition_height = Some(5);
        assert!(!latched.transition_fires_at(10));
        assert!(latched.transition_height.map_or(false, |t| 10 >= t));
        assert_eq!(
            evaluate_transition_from(TransitionState::Pos, TRANSITION_STAKE_THRESHOLD - 1, 10),
            TransitionState::Pos
        );
        assert_eq!(
            evaluate_transition_from(
                TransitionState::Transitioned,
                TRANSITION_STAKE_THRESHOLD - 1,
                10
            ),
            TransitionState::Pos
        );
        assert_eq!(
            crate::engine::Engine::mode_for_height(&latched, 10),
            TransitionState::Pos
        );
        // Custom genesis thresholds (Phase 13 integration fix):
        // the engine derives the mode from the STATE's
        // thresholds, so a test chain with S = 100 / H = 200
        // fires in the engine exactly where it fires in core.
        // These pins FAIL on the old constants-based derivation
        // (100 < 100,000; 200 < 43,200).
        let mut custom = state_with_bonded(100);
        custom.transition_stake_threshold = 100;
        custom.transition_height_threshold = 200;
        assert!(custom.transition_fires_at(11));
        assert_eq!(
            crate::engine::Engine::mode_for_height(&custom, 11),
            TransitionState::Transitioned,
            "custom S=100 fires on the stake arm at height 11"
        );
        let mut custom_h = state_with_bonded(0);
        custom_h.transition_stake_threshold = 100;
        custom_h.transition_height_threshold = 200;
        assert!(!custom_h.transition_fires_at(199));
        assert_eq!(
            crate::engine::Engine::mode_for_height(&custom_h, 199),
            TransitionState::PowMining,
            "custom H=200 has not fired at height 199"
        );
        assert!(custom_h.transition_fires_at(200));
        assert_eq!(
            crate::engine::Engine::mode_for_height(&custom_h, 200),
            TransitionState::Transitioned,
            "custom H=200 fires on the height arm at height 200"
        );
    }
}
