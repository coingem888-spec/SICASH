//! Slashing (ADR-012).
//!
//! Only objectively verifiable protocol violations are slashable.
//! In Phase 2 the only slashable offense is double-signing: one
//! validator signing two conflicting votes (same voter, height,
//! round, and vote type, different block hashes — see
//! [`crate::votes_conflict`]). Ordinary downtime alone is NOT
//! slashable: there is no code path that slashes for absence.
//!
//! The slash is 10% of the validator's current bonded stake
//! (minimum 1 unit when any stake is bonded, so a slash is never
//! a silent no-op). The slashed stake is destroyed: `State::
//! slash_validator` removes it from bonded stake and credits it
//! to no account and no ledger. The slash applies to the
//! validator's own state copy as soon as the evidence is observed;
//! the validator-set change takes effect at the next height.
//!
//! Phase 5 (ADR-027, Q-16(a)): evidence against a validator who
//! has left the bonded set but still holds locked unbonding stake
//! slashes that locked stake instead (`slash_unbonding`, 10% of
//! the unbonding stake, same floor). Once the stake has been
//! returned via `complete_unbond` there is nothing left to slash
//! — spendable balances are never slashed (ADR-023) — so that
//! evidence is a no-op at application time.

use sicash_core::{Address, Amount, State};

/// Slash rate: 1/10 of bonded stake.
pub const SLASH_RATE_NUM: u128 = 1;
/// Slash rate denominator.
pub const SLASH_RATE_DEN: u128 = 10;

/// The slash for a validator holding `bonded` stake: 10% of it,
/// with a floor of 1 unit when anything is bonded (so the slash is
/// never zero for a bonded validator). Zero bonded stake slashes
/// zero.
pub fn slash_amount(bonded: Amount) -> Amount {
    if bonded.0 == 0 {
        return Amount::ZERO;
    }
    let amount = bonded.0 * SLASH_RATE_NUM / SLASH_RATE_DEN;
    Amount(amount.max(1))
}

/// What applying one double-sign evidence did to the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvidenceSlashOutcome {
    /// Slashed `amount` from bonded stake.
    SlashedBonded(Amount),
    /// Slashed `amount` from locked unbonding stake (Phase 5,
    /// ADR-027: the voter had left the bonded set but the stake
    /// was still locked).
    SlashedUnbonding(Amount),
    /// Nothing to slash: no record, or no bonded and no unbonding
    /// stake left (the stake was already returned). The evidence
    /// is spent — it must not be retried against a balance.
    NothingToSlash,
}

/// Apply the slash for one double-sign evidence to the state.
/// The caller (sim harness, real node) invokes this once per
/// evidence a finalized block carries, identically on every node
/// that applies the block (ADR-015). Bonded stake is slashed
/// first; a validator with no bonded stake left but locked
/// unbonding stake is slashed from that stake instead. The
/// slashed stake is destroyed in both cases. This function never
/// fails when the record exists: the amount is computed from the
/// record's own current stake, so the state transition cannot
/// reject it.
pub fn slash_for_evidence(state: &mut State, voter: &Address) -> EvidenceSlashOutcome {
    let Some(rec) = state.validators.get(voter) else {
        return EvidenceSlashOutcome::NothingToSlash;
    };
    if rec.bonded_stake.0 > 0 {
        let amount = slash_amount(rec.bonded_stake);
        state
            .slash_validator(voter, amount)
            .expect("amount computed from the record's own bonded stake");
        return EvidenceSlashOutcome::SlashedBonded(amount);
    }
    if rec.unbonding_stake.0 > 0 {
        let amount = slash_amount(rec.unbonding_stake);
        state
            .slash_unbonding(voter, amount)
            .expect("amount computed from the record's own unbonding stake");
        return EvidenceSlashOutcome::SlashedUnbonding(amount);
    }
    EvidenceSlashOutcome::NothingToSlash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_is_ten_percent() {
        assert_eq!(slash_amount(Amount(1_000)), Amount(100));
        assert_eq!(slash_amount(Amount(1_000_000)), Amount(100_000));
        assert_eq!(slash_amount(Amount(0)), Amount::ZERO);
    }

    #[test]
    fn slash_has_a_floor_of_one() {
        // 10% of 5 would round to 0; the floor keeps the slash real.
        assert_eq!(slash_amount(Amount(5)), Amount(1));
        assert_eq!(slash_amount(Amount(9)), Amount(1));
        assert_eq!(slash_amount(Amount(10)), Amount(1));
        assert_eq!(slash_amount(Amount(19)), Amount(1));
        assert_eq!(slash_amount(Amount(20)), Amount(2));
    }

    #[test]
    fn slash_for_evidence_hits_bonded_then_unbonding_then_nothing() {
        use ed25519_dalek::SigningKey;
        use sicash_core::{Address, Genesis, DEV_CHAIN_ID};
        let k = SigningKey::from_bytes(&[0x11; 32]);
        let pk = k.verifying_key().to_bytes();
        let addr = Address::from_pubkey(&pk);
        let mut g = Genesis::empty(DEV_CHAIN_ID);
        g.initial_balances.insert(addr, Amount(1_000));
        let mut s = g.into_state();
        // Unknown validator: nothing to slash.
        assert_eq!(
            slash_for_evidence(&mut s, &addr),
            EvidenceSlashOutcome::NothingToSlash
        );
        s.bond(&addr, &pk, Amount(600)).unwrap();
        // Bonded: slashes bonded stake (10% of 600).
        assert_eq!(
            slash_for_evidence(&mut s, &addr),
            EvidenceSlashOutcome::SlashedBonded(Amount(60))
        );
        assert_eq!(s.validators.get(&addr).unwrap().bonded_stake, Amount(540));
        // Fully unbond the rest: slashes unbonding stake now.
        s.unbond(&addr, Amount(540)).unwrap();
        assert_eq!(
            slash_for_evidence(&mut s, &addr),
            EvidenceSlashOutcome::SlashedUnbonding(Amount(54))
        );
        assert_eq!(
            s.validators.get(&addr).unwrap().unbonding_stake,
            Amount(486)
        );
        // Return the stake: nothing left to slash.
        s.advance_epoch(1, 100).unwrap();
        s.advance_epoch(2, 200).unwrap();
        s.complete_unbond(&addr).unwrap();
        assert_eq!(
            slash_for_evidence(&mut s, &addr),
            EvidenceSlashOutcome::NothingToSlash
        );
        // The returned balance is untouched by the no-op.
        assert_eq!(s.balance(&addr), Amount(886));
    }
}
