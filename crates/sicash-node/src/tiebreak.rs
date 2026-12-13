//! Cross-round valid-value tie-break (ADR-107).
//!
//! The ADR-106 jitter is probabilistic and the latency
//! reproduction (`docs/vote-split-investigation-part-e/
//! latency-reproduction.md`) falsified its timing model as a
//! liveness predictor: the jitter gate applies to only 63–67%
//! of proposes (mid-round solves bypass it), the wedge is
//! stochastic (1 in 4 L300 runs, ~1 in 700 heights — not a
//! latency threshold), and a wedge ran 400+ rounds, far beyond
//! any plausible jitter-only failure. The tie-break attacks the
//! wedge attractor itself instead of the odds of one round:
//!
//! After a round ends with no prevote quorum (polka) and two or
//! more distinct VALID block hashes were in play that round,
//! both nodes deterministically agree on the same winner — the
//! minimum block hash — and the loser STANDS DOWN: it does not
//! propose its own block in the following rounds, so the next
//! round has exactly one proposer and both nodes prevote the
//! same block. The winner is frozen per height until the height
//! finalizes; it is voided after three consecutive stand-down
//! rounds in which the winner's block did not arrive (e.g. its
//! job was retired), or after three consecutive rounds in which
//! the winner's block arrived but no polka formed (C9: a
//! present-but-unprevotable winner must not stand the loser
//! down forever) — either void falls back to normal racing.
//! Other candidates arriving do not keep the freeze alive: only
//! the winner's arrival proves it is alive. A single missed
//! round does NOT void: it is usually a delivery miss, not a
//! dead winner (Part F, live round 1227). It is re-frozen from
//! the live candidate set when a later no-polka round shows two
//! or more candidates, so asymmetric freezes converge on the same
//! winner.
//!
//! What this is NOT: it never changes a vote rule, the
//! per-round first-seen rule, the lock rule, or finalization —
//! standing down only removes a competing proposal from the
//! network, so it cannot create a second finalizable value
//! (safety is untouched). It is PoW-mode only (PoS has a
//! designated proposer; splits do not occur there). Nodes may
//! freeze different winners from divergent candidate sets —
//! worst case both propose (one more split round, re-freeze) or
//! both stand down (one empty round, then void) — never a
//! safety violation, at most one wasted round.
//!
//! Trust boundary: a candidate hash is recorded only if it is
//! this node's own locally built block, was ACCEPTED by this
//! node's engine, or was rejected as `DuplicateProposal` AND
//! passes `Engine::check_proposal_valid` — so a peer cannot
//! freeze the tie-break on a garbage hash (see that method's
//! docs). The `TieBreak` itself is a pure state machine over
//! already-trusted hashes; all validation lives at the call
//! sites in `node.rs`.
//!
//! This module is pure (no I/O, no clock) so the whole decision
//! is unit-testable without a node.

use std::collections::{BTreeMap, BTreeSet};

use sicash_core::Hash;

/// No height observed yet.
const NO_HEIGHT: u64 = u64::MAX;

/// Empty stand-down rounds before the tie-break voids (Part F
/// wedge fix, complement): one missed round is usually a delivery
/// miss, not a dead winner (live round 1227: the winner's proposal
/// missed one round when its mining job hit the ~30 s stale
/// retirement, and the single-round void killed the freeze). The
/// freeze now survives up to two consecutive stand-down rounds in
/// which the winner's block did not arrive, and voids on the third.
/// Cost of waiting when the winner really is dead: at most two extra
/// wasted rounds (~4 s) per height. The void path is kept: without
/// any void, a freeze on a truly retired winner would stand the
/// loser down forever.
///
/// The count is keyed to the WINNER's absence, not to zero
/// candidates: a round in which some other block arrives but the
/// winner's does not is still a round the winner missed. (Counting
/// zero candidates instead let a live non-winner candidate keep a
/// dead winner's freeze alive forever — observed in the wedge
/// verification: the locked node's re-proposed block arrived every
/// round, so the streak never grew and the loser stood down for a
/// retired winner for 40+ rounds.)
pub const VOID_AFTER_EMPTY_STANDDOWN_ROUNDS: u32 = 3;

/// Arrived-but-no-polka rounds before the tie-break voids (C9):
/// a winner whose block ARRIVES every round but never forms a
/// prevote quorum is present yet unprevotable (the C9 case: a
/// far-future-timestamp block honest nodes prevote nil). The
/// absence void above can never fire for it — arrival resets
/// the absent streak — so the freeze would stand the loser
/// down forever. The freeze now also voids after this many
/// consecutive rounds in which the winner arrived but no polka
/// formed, consistent with the 3-round absence void
/// (ADR-108's complement). A polka, an absent round, or a
/// refreeze to a new winner resets the streak: only consecutive
/// arrived-but-unprevotable rounds count. The engine's
/// future-drift admission gate (C9) keeps such blocks from
/// becoming candidates at all; this void is the guarantee that
/// no frozen winner, however it got frozen, can stall a height
/// for more than a few rounds without a polka.
pub const VOID_AFTER_NO_POLKA_ROUNDS: u32 = 3;

/// What `on_round_end` decided about the round just ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TieBreakEvent {
    /// No tie-break was active and none was frozen.
    Noop,
    /// The tie-break was already active and stays as-is.
    Kept,
    /// A split round froze a winner for this height.
    Frozen { winner: Hash, candidates: usize },
    /// A later split round re-froze the winner from the live
    /// candidate set (the winner changed).
    Refrozen { winner: Hash, candidates: usize },
    /// The freeze voided — the winner's block stopped arriving
    /// while this node stood down, or it arrived for
    /// [`VOID_AFTER_NO_POLKA_ROUNDS`] consecutive rounds without
    /// a polka forming (C9): the tie-break is cleared, normal
    /// racing resumes.
    Voided { winner: Hash },
}

/// The tie-break state for the current height.
#[derive(Clone, Debug, Default)]
pub struct TieBreak {
    /// Height these observations belong to (`NO_HEIGHT` = none).
    height: u64,
    /// Candidate block hashes observed per round: round ->
    /// distinct hashes in play that round. Only rounds >= the
    /// current round are kept (`prune_before`).
    seen: BTreeMap<u32, BTreeSet<Hash>>,
    /// Frozen winner for the current height, if any.
    winner: Option<Hash>,
    /// Round in which this node stood down under the tie-break.
    stood_down_round: Option<u32>,
    /// Consecutive stand-down rounds in which the frozen
    /// winner's block did not arrive (other candidates arriving
    /// do not reset it — only the winner's arrival, or a round
    /// the node did not stand down in, does). The freeze voids
    /// only when this reaches
    /// [`VOID_AFTER_EMPTY_STANDDOWN_ROUNDS`].
    winner_absent_streak: u32,
    /// Consecutive rounds in which the frozen winner's block
    /// arrived but no polka formed (C9): a present-but-
    /// unprevotable winner. The freeze voids when this reaches
    /// [`VOID_AFTER_NO_POLKA_ROUNDS`]. Reset by a polka, by a
    /// round the winner missed, and by a refreeze.
    winner_no_polka_streak: u32,
}

impl TieBreak {
    pub fn new() -> Self {
        Self {
            height: NO_HEIGHT,
            seen: BTreeMap::new(),
            winner: None,
            stood_down_round: None,
            winner_absent_streak: 0,
            winner_no_polka_streak: 0,
        }
    }

    /// The frozen winner for `height`, if this tie-break belongs
    /// to that height and one is frozen.
    pub fn winner_for(&self, height: u64) -> Option<Hash> {
        if height == self.height {
            self.winner
        } else {
            None
        }
    }

    /// True when this node must stand down this round: a winner
    /// is frozen for `height` and it is not this node's own
    /// block. The winner proposes normally; every other holder
    /// of a competing block waits for the winner's block and
    /// prevotes it.
    pub fn stands_down(&self, height: u64, own_hash: Hash) -> bool {
        self.winner_for(height)
            .map_or(false, |winner| winner != own_hash)
    }

    /// Record a trusted candidate hash observed in `round` at
    /// `height`. A new height resets all state (fresh height,
    /// fresh tie-break).
    pub fn note_candidate(&mut self, height: u64, round: u32, hash: Hash) {
        if height != self.height {
            self.reset(height);
        }
        self.seen.entry(round).or_default().insert(hash);
    }

    /// Record that this node stood down in `round` at `height`
    /// (skipped its own proposal under the tie-break).
    pub fn note_stood_down(&mut self, height: u64, round: u32) {
        if height != self.height {
            self.reset(height);
        }
        self.stood_down_round = Some(round);
    }

    /// Evaluate the round just ended (timeout path only — see
    /// `node.rs::force_round_end`): `polka` is whether a prevote
    /// quorum formed in that round. Returns what happened so the
    /// caller can log it. A round that ended by proposal jump is
    /// not evaluated here: the jump itself delivered a valid
    /// block, so that round is already converging.
    pub fn on_round_end(&mut self, height: u64, round: u32, polka: bool) -> TieBreakEvent {
        if height != self.height {
            return TieBreakEvent::Noop;
        }
        let candidates = self.seen.get(&round).map_or(0, |s| s.len());
        if let Some(winner) = self.winner {
            // Standing down and the WINNER's block did not arrive
            // all round: the winner may be gone (job
            // retired/dropped) — or its proposal may simply have
            // missed this round (late, stale-round,
            // gossip-deduped). One missed round proves neither, so
            // count consecutive stand-down rounds the winner
            // missed and void only at the threshold. Other
            // candidates arriving do NOT reset the count: only the
            // winner's arrival proves it is alive.
            let winner_arrived = self
                .seen
                .get(&round)
                .map_or(false, |s| s.contains(&winner));
            if self.stood_down_round == Some(round) && !winner_arrived {
                self.winner_absent_streak += 1;
                // An absent round breaks the arrived-but-no-polka
                // streak (C9): only consecutive arrived rounds
                // count toward that void.
                self.winner_no_polka_streak = 0;
                if self.winner_absent_streak >= VOID_AFTER_EMPTY_STANDDOWN_ROUNDS {
                    self.winner = None;
                    self.stood_down_round = None;
                    self.winner_absent_streak = 0;
                    self.winner_no_polka_streak = 0;
                    return TieBreakEvent::Voided { winner };
                }
                return TieBreakEvent::Kept;
            }
            // Any other round outcome resets the absent streak:
            // the winner's block arrived, or this node did not
            // stand down this round.
            self.winner_absent_streak = 0;
            // A later split round re-freezes from the live set:
            // asymmetric freezes converge on the same winner.
            // A refreeze gives the new winner fresh streaks.
            if !polka && candidates >= 2 {
                let next = *self
                    .seen
                    .get(&round)
                    .expect("candidates >= 2 implies a set")
                    .iter()
                    .next()
                    .expect("non-empty set has a minimum");
                if next != winner {
                    self.winner = Some(next);
                    self.winner_no_polka_streak = 0;
                    return TieBreakEvent::Refrozen {
                        winner: next,
                        candidates,
                    };
                }
            }
            // C9: the winner arrived but no polka formed. One
            // such round can be a delivery/timing miss; three
            // consecutive ones mean the frozen winner cannot be
            // prevoted to a quorum (present but unprevotable),
            // so the freeze voids and racing resumes. A polka
            // (the freeze is working) or a round the winner
            // missed resets the streak.
            if !polka && winner_arrived {
                self.winner_no_polka_streak += 1;
                if self.winner_no_polka_streak >= VOID_AFTER_NO_POLKA_ROUNDS {
                    self.winner = None;
                    self.stood_down_round = None;
                    self.winner_absent_streak = 0;
                    self.winner_no_polka_streak = 0;
                    return TieBreakEvent::Voided { winner };
                }
            } else {
                self.winner_no_polka_streak = 0;
            }
            return TieBreakEvent::Kept;
        }
        if !polka && candidates >= 2 {
            let winner = *self
                .seen
                .get(&round)
                .expect("candidates >= 2 implies a set")
                .iter()
                .next()
                .expect("non-empty set has a minimum");
            self.winner = Some(winner);
            return TieBreakEvent::Frozen { winner, candidates };
        }
        TieBreakEvent::Noop
    }

    /// Drop candidate observations for rounds before `round`
    /// (the engine moved on; stale hashes are not live
    /// candidates for a future freeze). Called whenever the
    /// engine round advances.
    pub fn prune_before(&mut self, round: u32) {
        self.seen.retain(|r, _| *r >= round);
        if self.stood_down_round.map_or(false, |r| r < round) {
            self.stood_down_round = None;
        }
    }

    /// The height advanced: the tie-break belongs to the old
    /// height and is cleared wholesale.
    pub fn on_height_advanced(&mut self) {
        self.seen.clear();
        self.winner = None;
        self.stood_down_round = None;
        self.winner_absent_streak = 0;
        self.winner_no_polka_streak = 0;
        self.height = NO_HEIGHT;
    }

    fn reset(&mut self, height: u64) {
        self.seen.clear();
        self.winner = None;
        self.stood_down_round = None;
        self.winner_absent_streak = 0;
        self.winner_no_polka_streak = 0;
        self.height = height;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(b: u8) -> Hash {
        Hash([b; 32])
    }

    #[test]
    fn freeze_on_split_round_min_hash_wins() {
        // ADR-107 regression (pure): a round that ends with no
        // polka and two candidates freezes the minimum hash, and
        // the holder of the other block stands down while the
        // winner proposes normally.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x22));
        tb.note_candidate(5, 0, h(0x11));
        assert_eq!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen {
                winner: h(0x11),
                candidates: 2,
            }
        );
        assert_eq!(tb.winner_for(5), Some(h(0x11)));
        assert!(tb.stands_down(5, h(0x22)), "loser stands down");
        assert!(!tb.stands_down(5, h(0x11)), "winner proposes");
        assert!(
            tb.stands_down(5, h(0x33)),
            "any non-winner hash stands down"
        );
    }

    #[test]
    fn no_freeze_when_polka_formed_or_single_candidate() {
        // A round that formed a polka is converging already: no
        // tie-break, even with two candidates in play.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert_eq!(tb.on_round_end(5, 0, true), TieBreakEvent::Noop);
        assert_eq!(tb.winner_for(5), None);
        // One candidate is not a split: nothing to break.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        assert_eq!(tb.on_round_end(5, 0, false), TieBreakEvent::Noop);
        assert_eq!(tb.winner_for(5), None);
    }

    #[test]
    fn void_after_three_empty_stand_down_rounds_not_one() {
        // Part F fix (complement): a single empty stand-down
        // round is usually a delivery miss, not a dead winner —
        // the freeze survives the first two and voids on the
        // third consecutive empty stand-down round.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        tb.note_stood_down(5, 1);
        assert_eq!(tb.on_round_end(5, 1, false), TieBreakEvent::Kept);
        assert_eq!(tb.winner_for(5), Some(h(0x11)));
        tb.note_stood_down(5, 2);
        assert_eq!(tb.on_round_end(5, 2, false), TieBreakEvent::Kept);
        assert_eq!(tb.winner_for(5), Some(h(0x11)));
        tb.note_stood_down(5, 3);
        assert_eq!(
            tb.on_round_end(5, 3, false),
            TieBreakEvent::Voided { winner: h(0x11) }
        );
        assert_eq!(tb.winner_for(5), None);
        assert!(!tb.stands_down(5, h(0x22)));
    }

    #[test]
    fn void_when_winner_absent_but_other_candidates_arrive() {
        // Wedge-verification refinement: the void counts rounds
        // the WINNER missed, not rounds with zero candidates. A
        // live non-winner candidate arriving every round must NOT
        // keep a dead winner's freeze alive (observed live in the
        // fix testnet: the locked node's re-proposal arrived every
        // round while the frozen winner was retired, and the loser
        // stood down for it for 40+ rounds).
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        // Three stand-down rounds: a different block arrives each
        // round, the winner (0x11) never does. Void on the third.
        for round in 1..=3u32 {
            tb.note_stood_down(5, round);
            tb.note_candidate(5, round, h(0x33));
            let ev = tb.on_round_end(5, round, false);
            if round < 3 {
                assert_eq!(ev, TieBreakEvent::Kept);
                assert_eq!(tb.winner_for(5), Some(h(0x11)));
            } else {
                assert_eq!(ev, TieBreakEvent::Voided { winner: h(0x11) });
                assert_eq!(tb.winner_for(5), None);
            }
        }
        assert!(!tb.stands_down(5, h(0x22)));
    }

    #[test]
    fn winner_absent_streak_resets_on_arrival_or_no_standdown() {
        // The void counts CONSECUTIVE stand-down rounds the
        // winner missed: a round where the winner's block arrives
        // resets the streak, and so does a round the node did not
        // stand down in (e.g. it held no solution that round).
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        // Two empty stand-down rounds, then the winner arrives.
        tb.note_stood_down(5, 1);
        assert_eq!(tb.on_round_end(5, 1, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 2);
        assert_eq!(tb.on_round_end(5, 2, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 3);
        tb.note_candidate(5, 3, h(0x11));
        assert_eq!(tb.on_round_end(5, 3, false), TieBreakEvent::Kept);
        // The streak restarted: three more empties are needed.
        tb.note_stood_down(5, 4);
        assert_eq!(tb.on_round_end(5, 4, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 5);
        assert_eq!(tb.on_round_end(5, 5, false), TieBreakEvent::Kept);
        // A round with no stand-down (no solution held) resets.
        assert_eq!(tb.on_round_end(5, 6, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 7);
        assert_eq!(tb.on_round_end(5, 7, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 8);
        assert_eq!(tb.on_round_end(5, 8, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 9);
        assert_eq!(
            tb.on_round_end(5, 9, false),
            TieBreakEvent::Voided { winner: h(0x11) }
        );
    }

    #[test]
    fn void_on_empty_stand_down_round_and_kept_when_winner_arrives() {
        // Freeze at round 0, then the loser stands down in
        // rounds 1-3 with nothing arriving: the winner's block
        // is gone, so the third consecutive empty stand-down
        // round voids and racing resumes (K=3, Part F fix).
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        tb.note_stood_down(5, 1);
        assert_eq!(tb.on_round_end(5, 1, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 2);
        assert_eq!(tb.on_round_end(5, 2, false), TieBreakEvent::Kept);
        tb.note_stood_down(5, 3);
        assert_eq!(
            tb.on_round_end(5, 3, false),
            TieBreakEvent::Voided { winner: h(0x11) }
        );
        assert_eq!(tb.winner_for(5), None);
        assert!(!tb.stands_down(5, h(0x22)));
        // Same setup, but the winner's block DOES arrive in the
        // stand-down round: the tie-break is kept.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        tb.note_stood_down(5, 1);
        tb.note_candidate(5, 1, h(0x11));
        assert_eq!(tb.on_round_end(5, 1, false), TieBreakEvent::Kept);
        assert_eq!(tb.winner_for(5), Some(h(0x11)));
        assert!(tb.stands_down(5, h(0x22)));
    }

    #[test]
    fn void_after_three_arrived_no_polka_rounds_and_polka_resets() {
        // C9: a winner that arrives every round but never forms
        // a polka (present but unprevotable) voids on the third
        // consecutive such round; a polka resets the streak.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        // Two arrived-but-no-polka rounds: kept.
        for round in 1..=2u32 {
            tb.note_stood_down(5, round);
            tb.note_candidate(5, round, h(0x11));
            assert_eq!(tb.on_round_end(5, round, false), TieBreakEvent::Kept);
        }
        // A polka round resets the streak (the freeze works).
        tb.note_stood_down(5, 3);
        tb.note_candidate(5, 3, h(0x11));
        assert_eq!(tb.on_round_end(5, 3, true), TieBreakEvent::Kept);
        // Three fresh arrived-but-no-polka rounds void.
        for round in 4..=6u32 {
            tb.note_stood_down(5, round);
            tb.note_candidate(5, round, h(0x11));
            let ev = tb.on_round_end(5, round, false);
            if round < 6 {
                assert_eq!(ev, TieBreakEvent::Kept);
            } else {
                assert_eq!(ev, TieBreakEvent::Voided { winner: h(0x11) });
            }
        }
        assert_eq!(tb.winner_for(5), None);
        assert!(!tb.stands_down(5, h(0x22)));
    }

    #[test]
    fn refreeze_tracks_live_minimum() {
        // A later split round with a smaller live hash re-freezes
        // to it, so asymmetric freezes converge on one winner.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x22));
        tb.note_candidate(5, 0, h(0x33));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen {
                winner,
                ..
            } if winner == h(0x22)
        ));
        tb.note_candidate(5, 1, h(0x22));
        tb.note_candidate(5, 1, h(0x11));
        assert_eq!(
            tb.on_round_end(5, 1, false),
            TieBreakEvent::Refrozen {
                winner: h(0x11),
                candidates: 2,
            }
        );
        assert_eq!(tb.winner_for(5), Some(h(0x11)));
    }

    #[test]
    fn height_change_clears_and_prune_drops_stale_rounds() {
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 0, h(0x22));
        assert!(matches!(
            tb.on_round_end(5, 0, false),
            TieBreakEvent::Frozen { .. }
        ));
        tb.on_height_advanced();
        assert_eq!(tb.winner_for(5), None);
        assert!(!tb.stands_down(5, h(0x22)));
        // A fresh height starts clean: one candidate, no freeze.
        tb.note_candidate(6, 0, h(0x11));
        assert_eq!(tb.on_round_end(6, 0, false), TieBreakEvent::Noop);
        // Pruning drops stale rounds but keeps the current one.
        let mut tb = TieBreak::new();
        tb.note_candidate(5, 0, h(0x11));
        tb.note_candidate(5, 1, h(0x22));
        tb.prune_before(1);
        assert_eq!(tb.on_round_end(5, 0, false), TieBreakEvent::Noop);
        assert_eq!(tb.on_round_end(5, 1, false), TieBreakEvent::Noop);
    }
}
