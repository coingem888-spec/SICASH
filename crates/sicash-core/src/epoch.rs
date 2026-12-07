//! Block-based epoch tracking (ADR-067/068/069–071, ADR-076, ADR-066).
//!
//! Epochs change every [`EPOCH_LENGTH_BLOCKS`] blocks — a protocol
//! value, fixed at 1,440 blocks (one day at the 60 s block target).
//! The 100-block/epoch convention used by some test harnesses is
//! NOT a protocol value and must never leak in here.
//!
//! Reward pool (ADR-069–071): the initial pool is
//! [`INITIAL_POOL_PER_DAY`] SICASH per epoch (per day), halving
//! every [`HALVING_INTERVAL_EPOCHS`] epochs by integer right-shift
//! (floor — the Bitcoin rule), exactly the same formula as the
//! simulator's `halving_pool()` in `sicash-economics`, so node and
//! simulator agree exactly. Total supply converges to 20,996,990
//! over 14 eras (pool reaches 1/day in era 13, 0 in era 14).
//!
//! Settlement (ADR-076): rewards of epoch `e` settle at `e + 3`
//! (dispute window 2 epochs + 1). Evidence window is 2 epochs
//! (ADR-078).
//!
//! Bootstrap burn suspension (ADR-066): the burn is suspended for
//! the first `N` epochs where `N = dispute_window + 2` — derived,
//! not hardcoded — so the burn takes effect from epoch 4.

use crate::vcr::DISPUTE_WINDOW_EPOCHS;

/// Blocks per epoch (ADR-067/068). Protocol value: 1,440.
pub const EPOCH_LENGTH_BLOCKS: u64 = 1_440;

/// Initial reward pool per epoch, in SICASH (ADR-071).
pub const INITIAL_POOL_PER_DAY: u64 = 14_384;

/// Epochs between halvings (ADR-070): 730 epochs = 2 years.
pub const HALVING_INTERVAL_EPOCHS: u64 = 730;

/// Evidence window in epochs (ADR-078).
pub const EVIDENCE_WINDOW_EPOCHS: u64 = 2;

/// Settlement delay in epochs (ADR-076): rewards of epoch `e`
/// settle at `e + SETTLEMENT_DELAY_EPOCHS` (dispute window + 1).
pub const SETTLEMENT_DELAY_EPOCHS: u64 = DISPUTE_WINDOW_EPOCHS + 1;

/// Number of leading epochs during which the burn is suspended
/// (ADR-066): `N = dispute_window + 2`, derived, not hardcoded.
/// The burn takes effect from epoch [`BURN_SUSPENSION_EPOCHS`].
pub const BURN_SUSPENSION_EPOCHS: u64 = DISPUTE_WINDOW_EPOCHS + 2;

/// Total supply the halving schedule converges to (ADR-071):
/// sum over 14 eras of `pool(era) * 730` = 20,996,990.
pub const TOTAL_SUPPLY_CONVERGED: u64 = 20_996_990;

/// Epoch containing `height` (ADR-067): `height / 1,440`.
pub fn epoch_of(height: u64) -> u64 {
    epoch_of_blocks(height, EPOCH_LENGTH_BLOCKS)
}

/// Epoch containing `height` for a given epoch length in blocks.
/// The parameterised form exists so the node can run a shortened
/// TEST-ONLY epoch length (debug builds only — see the node);
/// the protocol value is always [`EPOCH_LENGTH_BLOCKS`]. A length
/// of 0 is treated as 1 (never divide by zero).
pub fn epoch_of_blocks(height: u64, epoch_blocks: u64) -> u64 {
    height / epoch_blocks.max(1)
}

/// First block height of `epoch`.
pub fn epoch_start_height(epoch: u64) -> u64 {
    epoch * EPOCH_LENGTH_BLOCKS
}

/// Last block height of `epoch` (inclusive).
pub fn epoch_end_height(epoch: u64) -> u64 {
    epoch_start_height(epoch) + EPOCH_LENGTH_BLOCKS - 1
}

/// Reward pool for `epoch` in SICASH (ADR-069–071).
///
/// `INITIAL_POOL_PER_DAY >> (epoch / HALVING_INTERVAL_EPOCHS)`:
/// integer halving, floor — the Bitcoin rule, identical to the
/// simulator's `halving_pool()`. Era 64 or later shifts to zero
/// (the pool is exhausted long before that: 14,384 halves to zero
/// in 14 eras).
pub fn pool_for_epoch(epoch: u64) -> u64 {
    let era = epoch / HALVING_INTERVAL_EPOCHS;
    if era >= 64 {
        return 0;
    }
    INITIAL_POOL_PER_DAY >> era
}

/// Epoch at which rewards earned in `epoch` settle (ADR-076):
/// `epoch + 3` (dispute window 2 epochs + 1).
pub fn settle_epoch(epoch: u64) -> u64 {
    epoch + SETTLEMENT_DELAY_EPOCHS
}

/// Whether the burn is suspended during `epoch` (ADR-066):
/// suspended for epochs `0..BURN_SUSPENSION_EPOCHS`, effective
/// from epoch 4.
pub fn is_burn_suspended(epoch: u64) -> bool {
    epoch < BURN_SUSPENSION_EPOCHS
}

/// Whether the burn is in effect during `epoch` (ADR-066):
/// from epoch 4 onward.
pub fn is_burn_effective(epoch: u64) -> bool {
    !is_burn_suspended(epoch)
}

/// Node-side epoch tracker: holds the current chain height and
/// answers every epoch question the node needs — current epoch,
/// reward pool, settlement epoch, and burn suspension — from that
/// single source of truth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpochTracker {
    /// Current chain height (genesis = 0).
    pub height: u64,
}

impl EpochTracker {
    /// Tracker at genesis (height 0, epoch 0).
    pub fn new() -> Self {
        Self { height: 0 }
    }

    /// Tracker at `height`.
    pub fn at_height(height: u64) -> Self {
        Self { height }
    }

    /// Move the tracker to `height`. Heights must not go
    /// backwards; callers advancing past a reorg should rebuild
    /// from the new tip instead.
    pub fn set_height(&mut self, height: u64) {
        debug_assert!(height >= self.height, "epoch tracker height went backwards");
        self.height = height;
    }

    /// Current chain height.
    pub fn height(&self) -> u64 {
        self.height
    }

    /// Current epoch for the tracked height.
    pub fn epoch(&self) -> u64 {
        epoch_of(self.height)
    }

    /// Reward pool for the current epoch, in SICASH.
    pub fn pool(&self) -> u64 {
        pool_for_epoch(self.epoch())
    }

    /// Epoch at which rewards earned in the current epoch settle.
    pub fn settle_epoch(&self) -> u64 {
        settle_epoch(self.epoch())
    }

    /// Whether the burn is suspended in the current epoch.
    pub fn is_burn_suspended(&self) -> bool {
        is_burn_suspended(self.epoch())
    }

    /// Whether the burn is in effect in the current epoch.
    pub fn is_burn_effective(&self) -> bool {
        is_burn_effective(self.epoch())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_boundaries() {
        assert_eq!(epoch_of(0), 0);
        assert_eq!(epoch_of(1), 0);
        assert_eq!(epoch_of(1_439), 0);
        assert_eq!(epoch_of(1_440), 1);
        assert_eq!(epoch_of(1_441), 1);
        assert_eq!(epoch_of(2_879), 1);
        assert_eq!(epoch_of(2_880), 2);
        // Protocol epoch length is 1,440 — not the 100-block
        // test-harness convention.
        assert_eq!(EPOCH_LENGTH_BLOCKS, 1_440);
        assert_eq!(epoch_start_height(0), 0);
        assert_eq!(epoch_end_height(0), 1_439);
        assert_eq!(epoch_start_height(1), 1_440);
        assert_eq!(epoch_end_height(1), 2_879);
    }

    #[test]
    fn pool_halving_schedule() {
        assert_eq!(pool_for_epoch(0), 14_384);
        assert_eq!(pool_for_epoch(729), 14_384);
        assert_eq!(pool_for_epoch(730), 7_192);
        assert_eq!(pool_for_epoch(1_460), 3_596);
        // Era 13 (epochs 9,490..10,219): pool 1/day.
        assert_eq!(pool_for_epoch(9_490), 1);
        assert_eq!(pool_for_epoch(10_219), 1);
        // Era 14 (epoch 10,220 onward): pool 0.
        assert_eq!(pool_for_epoch(10_220), 0);
        assert_eq!(pool_for_epoch(100_000), 0);
        assert_eq!(HALVING_INTERVAL_EPOCHS, 730);
        assert_eq!(INITIAL_POOL_PER_DAY, 14_384);
    }

    #[test]
    fn total_supply_converges() {
        // Sum over 14 eras of pool(era) * 730 epochs/era.
        let mut total: u64 = 0;
        for era in 0..14u64 {
            total += pool_for_epoch(era * HALVING_INTERVAL_EPOCHS) * HALVING_INTERVAL_EPOCHS;
        }
        assert_eq!(total, 20_996_990);
        assert_eq!(total, TOTAL_SUPPLY_CONVERGED);
        // Era 14 contributes nothing.
        assert_eq!(pool_for_epoch(14 * HALVING_INTERVAL_EPOCHS), 0);
    }

    #[test]
    fn settlement_delay() {
        assert_eq!(SETTLEMENT_DELAY_EPOCHS, 3);
        assert_eq!(settle_epoch(0), 3);
        assert_eq!(settle_epoch(1), 4);
        assert_eq!(settle_epoch(729), 732);
        assert_eq!(settle_epoch(730), 733);
        // Dispute window is 2 epochs; evidence window matches it.
        assert_eq!(DISPUTE_WINDOW_EPOCHS, 2);
        assert_eq!(EVIDENCE_WINDOW_EPOCHS, 2);
    }

    #[test]
    fn bootstrap_burn_suspension() {
        // N = dispute_window + 2, derived — not a hardcoded 4.
        assert_eq!(BURN_SUSPENSION_EPOCHS, DISPUTE_WINDOW_EPOCHS + 2);
        assert_eq!(BURN_SUSPENSION_EPOCHS, 4);
        for epoch in 0..4u64 {
            assert!(is_burn_suspended(epoch), "epoch {epoch} must suspend burn");
            assert!(!is_burn_effective(epoch));
        }
        for epoch in [4, 5, 100, 730] {
            assert!(!is_burn_suspended(epoch), "epoch {epoch} must burn");
            assert!(is_burn_effective(epoch));
        }
    }

    #[test]
    fn tracker_tracks_height() {
        let mut t = EpochTracker::new();
        assert_eq!(t.height(), 0);
        assert_eq!(t.epoch(), 0);
        assert_eq!(t.pool(), 14_384);
        assert_eq!(t.settle_epoch(), 3);
        assert!(t.is_burn_suspended());
        assert!(!t.is_burn_effective());

        t.set_height(1_439);
        assert_eq!(t.epoch(), 0);
        assert_eq!(t.pool(), 14_384);

        t.set_height(1_440);
        assert_eq!(t.epoch(), 1);
        assert_eq!(t.pool(), 14_384);
        assert_eq!(t.settle_epoch(), 4);

        // Epoch 730 (height 1,051,200): first halved pool.
        let t2 = EpochTracker::at_height(730 * 1_440);
        assert_eq!(t2.epoch(), 730);
        assert_eq!(t2.pool(), 7_192);

        // Epoch 4 (height 5,760): burn takes effect.
        let t3 = EpochTracker::at_height(4 * 1_440);
        assert_eq!(t3.epoch(), 4);
        assert!(!t3.is_burn_suspended());
        assert!(t3.is_burn_effective());
    }
}
