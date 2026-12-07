//! Supply reconciliation (Phase 11, item 12).
//!
//! The chain issues native supply in exactly two places, both
//! in the state machine: settlement minting (point rewards of an
//! epoch settle to spendable balances at e+3) and PoW block
//! rewards (5 per PoW block, credited as bonded stake). Both are
//! recorded in the cumulative `issued_total` ledger in `State`
//! (Phase D, W6), so the supply equation closes as-is:
//!
//! ```text
//! genesis_total + issued_total
//!   = SUM(all account balances)
//!   + SUM(all bonded stake)
//!   + SUM(all unbonding stake)
//!   + total burned (mining + fee + bridge ledgers)
//!   + bridge locked native (still native supply, just locked)
//!   + slashed_total (stake destroyed by slashes)
//! ```
//!
//! Faucet drips are ordinary `Transfer`s from a genesis-funded
//! account (ADR-046) — they move supply, they never create it —
//! so they need no term of their own. Wrapped bridge balances
//! are a SEPARATE token and never enter this equation (ADR-040).
//!
//! Two honest limits of state-only reconciliation, both pinned
//! by tests here rather than hidden — both now CLOSED by a
//! cumulative ledger in state:
//!
//! 1. **Slashes destroy supply with no ledger — CLOSED (Phase
//!    12, ADR-060).** `slash_validator` and `slash_unbonding`
//!    remove bonded/unbonding stake and credit it to no account
//!    and no burn ledger (ADR-012/ADR-023), but every slash now
//!    adds exactly the slashed amount to `State::slashed_total`,
//!    so the equation closes. `slash_reconciles_with_
//!    slashed_total_ledger` proves it; the old shortfall test is
//!    kept, renamed `slash_breaks_pre_field_reconciliation_...`,
//!    as the regression test for pre-field behaviour (a state
//!    without the ledger is short by exactly the slashed
//!    amount).
//! 2. **Issuance had no ledger — CLOSED (Phase D, W6).**
//!    Settlement minting and PoW block rewards used to leave an
//!    `excess` equal to `settled_mints + block_rewards_total`
//!    (the Phase 13 testnet asserted exactly that excess). Both
//!    now add to `State::issued_total`, so the equation closes
//!    as-is. `issuance_reconciles_with_issued_total_ledger`
//!    proves it.
//!
//! Burns have no transaction path yet: `State::apply_burn`
//! exists as a primitive but no `TxBody` carries a burn, so on
//! a live node the burn ledgers stay zero. The burn term is
//! exercised here through the primitive directly; until a burn
//! transaction exists, a live-chain reconciliation always has
//! burns = 0.
//!
//! The `reconcile` helper in this file is the reference
//! implementation of the equation. The operator-facing version is
//! `scripts/supply-reconcile.sh`, which runs the same equation
//! against a live node over the CLI (`account` / `validator`)
//! and fails loudly (non-zero exit + the mismatch named) on any
//! remainder.

use sicash_core::{
    Address, Amount, BridgeOp, BurnCategory, Genesis, State, Transaction, TxBody, DEV_CHAIN_ID,
};

/// One side of the supply equation, with the remainder split into
/// `missing` (genesis issued more than the state accounts for)
/// and `excess` (the state accounts for more than genesis issued)
/// so a mismatch is never hidden by signed arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SupplyBreakdown {
    /// Total issued at genesis (sum of the `fund` lines).
    pub genesis_total: u128,
    /// Sum of every account's spendable balance.
    pub balances: u128,
    /// Sum of every validator's bonded stake.
    pub bonded: u128,
    /// Sum of every validator's unbonding (locked) stake.
    pub unbonding: u128,
    /// Burned for mining eligibility.
    pub burned_mining: u128,
    /// Burned as fees.
    pub burned_fee: u128,
    /// Burned by the bridge.
    pub burned_bridge: u128,
    /// Native locked on the bridge (still native supply).
    pub bridge_locked: u128,
    /// Cumulative stake destroyed by slashes (ADR-060).
    pub slashed: u128,
    /// Cumulative native supply issued by the state machine
    /// (settlement minting + PoW block rewards, Phase D W6).
    pub issued: u128,
    /// `genesis_total + issued - accounted`, when positive.
    pub missing: u128,
    /// `accounted - (genesis_total + issued)`, when positive.
    pub excess: u128,
}

impl SupplyBreakdown {
    /// Everything the state accounts for, across all buckets.
    pub fn accounted(&self) -> u128 {
        self.balances
            .checked_add(self.bonded)
            .and_then(|v| v.checked_add(self.unbonding))
            .and_then(|v| v.checked_add(self.burned_mining))
            .and_then(|v| v.checked_add(self.burned_fee))
            .and_then(|v| v.checked_add(self.burned_bridge))
            .and_then(|v| v.checked_add(self.bridge_locked))
            .and_then(|v| v.checked_add(self.slashed))
            .expect("supply reconciliation overflowed u128: amounts cannot be summed")
    }

    /// True exactly when the state accounts for every unit of
    /// genesis supply — no missing, no excess.
    pub fn balanced(&self) -> bool {
        self.missing == 0 && self.excess == 0
    }
}

/// Reconcile `state` against `genesis_total`: sum every bucket
/// the state holds and report the remainder. Never panics on a
/// mismatch — a mismatch is data, returned in `missing`/`excess`.
/// Panics only on u128 overflow, which cannot happen for real
/// chain amounts and would itself be a fail-loud signal.
///
/// The equation closes as-is (Phase D, W6): `genesis_total +
/// issued_total` is the supply the chain must account for, and
/// `slashed_total` is one of the buckets it is accounted in.
pub fn reconcile(state: &State, genesis_total: u128) -> SupplyBreakdown {
    let balances = state
        .accounts
        .values()
        .fold(0u128, |acc, a| acc.saturating_add(a.balance.0));
    let (bonded, unbonding) = state.validators.values().fold((0u128, 0u128), |(b, u), r| {
        (
            b.saturating_add(r.bonded_stake.0),
            u.saturating_add(r.unbonding_stake.0),
        )
    });
    let accounted = balances
        .saturating_add(bonded)
        .saturating_add(unbonding)
        .saturating_add(state.burns.mining.0)
        .saturating_add(state.burns.fee.0)
        .saturating_add(state.burns.bridge.0)
        .saturating_add(state.bridge.locked_total.0)
        .saturating_add(state.slashed_total.0);
    let issued = state.issued_total.0;
    let total_issued = genesis_total.saturating_add(issued);
    let (missing, excess) = if total_issued >= accounted {
        (total_issued - accounted, 0)
    } else {
        (0, accounted - total_issued)
    };
    SupplyBreakdown {
        genesis_total,
        balances,
        bonded,
        unbonding,
        burned_mining: state.burns.mining.0,
        burned_fee: state.burns.fee.0,
        burned_bridge: state.burns.bridge.0,
        bridge_locked: state.bridge.locked_total.0,
        slashed: state.slashed_total.0,
        issued,
        missing,
        excess,
    }
}

/// The PRE-FIELD reconciler (Phase 11, ADR-060): the same sums
/// as `reconcile` but WITHOUT the `slashed_total` and
/// `issued_total` ledgers — the equation as it stood before
/// either field existed. Used only by the regression test that
/// pins the pre-field behaviour: a slash leaves exactly the
/// slashed amount missing, and issuance leaves exactly the
/// issued amount as excess. Any other use is a bug.
pub fn reconcile_pre_field(state: &State, genesis_total: u128) -> SupplyBreakdown {
    let balances = state
        .accounts
        .values()
        .fold(0u128, |acc, a| acc.saturating_add(a.balance.0));
    let (bonded, unbonding) = state.validators.values().fold((0u128, 0u128), |(b, u), r| {
        (
            b.saturating_add(r.bonded_stake.0),
            u.saturating_add(r.unbonding_stake.0),
        )
    });
    let accounted = balances
        .saturating_add(bonded)
        .saturating_add(unbonding)
        .saturating_add(state.burns.mining.0)
        .saturating_add(state.burns.fee.0)
        .saturating_add(state.burns.bridge.0)
        .saturating_add(state.bridge.locked_total.0);
    let (missing, excess) = if genesis_total >= accounted {
        (genesis_total - accounted, 0)
    } else {
        (0, accounted - genesis_total)
    };
    SupplyBreakdown {
        genesis_total,
        balances,
        bonded,
        unbonding,
        burned_mining: state.burns.mining.0,
        burned_fee: state.burns.fee.0,
        burned_bridge: state.burns.bridge.0,
        bridge_locked: state.bridge.locked_total.0,
        slashed: 0,
        issued: 0,
        missing,
        excess,
    }
}

/// `saturating_add` in `reconcile` hides overflow by clamping;
/// this test-only helper recomputes the same sums with checked
/// arithmetic so a test can prove no clamping happened for the
/// amounts it uses. (Real chain amounts are far below u128::MAX;
/// the production script uses shell arithmetic on the same
/// small numbers.)
fn checked_accounted(b: &SupplyBreakdown) -> Option<u128> {
    b.balances
        .checked_add(b.bonded)?
        .checked_add(b.unbonding)?
        .checked_add(b.burned_mining)?
        .checked_add(b.burned_fee)?
        .checked_add(b.burned_bridge)?
        .checked_add(b.bridge_locked)?
        .checked_add(b.slashed)
}

fn addr(b: u8) -> Address {
    Address([b; 32])
}

fn key(seed: u8) -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
}

fn pubkey_of(seed: u8) -> [u8; 32] {
    key(seed).verifying_key().to_bytes()
}

/// Genesis with three funded accounts; the bonded validator's
/// address is derived from its key, so the bond path works.
fn genesis_state() -> (State, Address, Address, Address) {
    let a = Address::from_pubkey(&pubkey_of(0xA1));
    let b = addr(0x02);
    let c = addr(0x03);
    let mut g = Genesis::empty(DEV_CHAIN_ID);
    g.initial_balances.insert(a, Amount(1_000_000));
    g.initial_balances.insert(b, Amount(500_000));
    g.initial_balances.insert(c, Amount(100_000));
    (g.into_state(), a, b, c)
}

fn transfer(sender: Address, recipient: Address, amount: u128, nonce: u64) -> Transaction {
    Transaction {
        sender,
        nonce,
        memo: Vec::new(),
        body: TxBody::Transfer {
            recipient,
            amount: Amount(amount),
        },
    }
}

#[test]
fn genesis_only_reconciles() {
    let (state, _, _, _) = genesis_state();
    let b = reconcile(&state, 1_600_000);
    assert!(b.balanced(), "genesis-only state must reconcile: {b:?}");
    assert_eq!(b.balances, 1_600_000);
    assert_eq!(b.bonded, 0);
    assert_eq!(b.unbonding, 0);
    assert_eq!(b.burned_mining + b.burned_fee + b.burned_bridge, 0);
    assert_eq!(b.bridge_locked, 0);
    assert_eq!(checked_accounted(&b), Some(1_600_000));
}

#[test]
fn transfers_bonds_burns_bridge_lock_and_unbond_reconcile() {
    let (mut s, a, b, c) = genesis_state();
    let d = addr(0x04);

    // A -> D 250,000 (transfer creates the recipient account).
    s.apply_transaction(&transfer(a, d, 250_000, 0)).unwrap();
    // A bonds 100,000 (balance -> bonded stake).
    s.apply_transaction(&Transaction {
        sender: a,
        nonce: 1,
        memo: Vec::new(),
        body: TxBody::Bond {
            pubkey: pubkey_of(0xA1),
            amount: Amount(100_000),
        },
    })
    .unwrap();
    // B -> A 50,000.
    s.apply_transaction(&transfer(b, a, 50_000, 0)).unwrap();
    // Burns in all three ledgers (state primitive; no burn
    // transaction type exists yet — see the module docs).
    s.apply_burn(&b, Amount(5_000), BurnCategory::Mining)
        .unwrap();
    s.apply_burn(&c, Amount(3_000), BurnCategory::Fee).unwrap();
    s.apply_burn(&a, Amount(2_000), BurnCategory::Bridge)
        .unwrap();
    // B locks 50,000 native on the bridge (balance -> locked).
    s.apply_transaction(&Transaction {
        sender: b,
        nonce: 1,
        memo: Vec::new(),
        body: TxBody::Bridge(BridgeOp::Lock {
            src_chain_id: DEV_CHAIN_ID,
            dest_chain_id: DEV_CHAIN_ID + 1,
            recipient: d,
            amount: Amount(50_000),
        }),
    })
    .unwrap();
    // A unbonds 40,000; two epoch advances mature it; completing
    // returns it to A's spendable balance.
    s.unbond(&a, Amount(40_000)).unwrap();
    s.advance_epoch(1, 1).unwrap();
    s.advance_epoch(2, 2).unwrap();
    s.complete_unbond(&a).unwrap();

    let br = reconcile(&s, 1_600_000);
    // A: 1,000,000 - 250,000 - 100,000 + 50,000 - 2,000 + 40,000
    //    = 738,000. B: 500,000 - 50,000 - 5,000 - 50,000 = 395,000.
    // C: 100,000 - 3,000 = 97,000. D: 250,000.
    assert_eq!(br.balances, 738_000 + 395_000 + 97_000 + 250_000);
    assert_eq!(br.bonded, 60_000);
    assert_eq!(br.unbonding, 0);
    assert_eq!(br.burned_mining, 5_000);
    assert_eq!(br.burned_fee, 3_000);
    assert_eq!(br.burned_bridge, 2_000);
    assert_eq!(br.bridge_locked, 50_000);
    assert_eq!(checked_accounted(&br), Some(1_600_000));
    assert!(
        br.balanced(),
        "every bucket must account for genesis supply: {br:?}"
    );
}

#[test]
fn unbonding_stake_is_counted_while_locked() {
    let (mut s, a, _, _) = genesis_state();
    s.apply_transaction(&Transaction {
        sender: a,
        nonce: 0,
        memo: Vec::new(),
        body: TxBody::Bond {
            pubkey: pubkey_of(0xA1),
            amount: Amount(100_000),
        },
    })
    .unwrap();
    // Halfway through unbonding: 60,000 bonded + 40,000 locked
    // in unbonding. Both count; neither is spendable.
    s.unbond(&a, Amount(40_000)).unwrap();
    let br = reconcile(&s, 1_600_000);
    assert_eq!(br.balances, 1_500_000);
    assert_eq!(br.bonded, 60_000);
    assert_eq!(br.unbonding, 40_000);
    assert!(br.balanced(), "locked unbonding stake is supply: {br:?}");
}

#[test]
fn wrapped_balances_never_enter_native_supply() {
    let (mut s, _, _, _) = genesis_state();
    // Simulate a minted wrapped balance on the destination side
    // (written directly: the full mint path needs a two-chain
    // finality proof, which is bridge test territory, not this
    // reconciler's). Wrapped is a separate token (ADR-040).
    let d = addr(0x04);
    s.bridge.wrapped.insert(d, Amount(123_456));
    s.bridge.minted_total = Amount(123_456);
    let br = reconcile(&s, 1_600_000);
    assert!(
        br.balanced(),
        "wrapped must not move the native equation: {br:?}"
    );
    assert_eq!(br.balances, 1_600_000);
    // The reconciler deliberately has no wrapped field: if wrapped
    // ever leaked into `balances`, this test would go red.
}

#[test]
fn slash_breaks_pre_field_reconciliation_by_exactly_the_slashed_amount() {
    // THE PRE-FIELD REGRESSION TEST (Phase 11, ADR-060): a
    // reconciler WITHOUT the `slashed_total` ledger cannot close
    // after a slash. This test pins the shortfall to exactly the
    // slashed amount, so the gap the ledger closes is measured,
    // not assumed — and so the ledger itself (`slash_reconciles_
    // with_slashed_total_ledger`, below) can be verified against
    // it. It uses `reconcile_pre_field` deliberately; the live
    // `reconcile` closes (see the next test).
    let (mut s, a, _, _) = genesis_state();
    s.apply_transaction(&Transaction {
        sender: a,
        nonce: 0,
        memo: Vec::new(),
        body: TxBody::Bond {
            pubkey: pubkey_of(0xA1),
            amount: Amount(100_000),
        },
    })
    .unwrap();
    s.unbond(&a, Amount(40_000)).unwrap();
    s.slash_validator(&a, Amount(10_000)).unwrap();
    s.slash_unbonding(&a, Amount(5_000)).unwrap();

    let br = reconcile_pre_field(&s, 1_600_000);
    assert!(!br.balanced(), "a slash must leave a remainder: {br:?}");
    assert_eq!(br.missing, 15_000, "remainder must equal total slashed");
    assert_eq!(br.excess, 0);
    assert_eq!(br.bonded, 50_000);
    assert_eq!(br.unbonding, 35_000);
    // And the state's burn ledgers did NOT absorb the slash:
    assert_eq!(s.total_burned(), Amount::ZERO);
}

#[test]
fn slash_reconciles_with_slashed_total_ledger() {
    // The same scenario as the pre-field regression test, but
    // through the live `reconcile`: the `slashed_total` ledger
    // (Phase 12, ADR-060) closes the equation — the slash is
    // accounted for, in-state, with no log replay.
    let (mut s, a, _, _) = genesis_state();
    s.apply_transaction(&Transaction {
        sender: a,
        nonce: 0,
        memo: Vec::new(),
        body: TxBody::Bond {
            pubkey: pubkey_of(0xA1),
            amount: Amount(100_000),
        },
    })
    .unwrap();
    s.unbond(&a, Amount(40_000)).unwrap();
    s.slash_validator(&a, Amount(10_000)).unwrap();
    s.slash_unbonding(&a, Amount(5_000)).unwrap();

    assert_eq!(s.slashed_total, Amount(15_000));
    let br = reconcile(&s, 1_600_000);
    assert_eq!(br.slashed, 15_000);
    assert_eq!(br.bonded, 50_000);
    assert_eq!(br.unbonding, 35_000);
    assert_eq!(checked_accounted(&br), Some(1_600_000));
    assert!(
        br.balanced(),
        "the slashed_total ledger must close the equation: {br:?}"
    );
}

#[test]
fn issuance_reconciles_with_issued_total_ledger() {
    // The Phase 13 testnet's excess, closed as-is: settlement
    // minting plus PoW block rewards used to leave an excess of
    // exactly `settled_mints + block_rewards_total`. With the
    // `issued_total` ledger (Phase D, W6) the equation closes —
    // and the pre-field reconciler still shows the old excess,
    // pinning what the ledger closes.
    let (mut s, a, _, _) = genesis_state();
    // Epoch 0's points, all to `a`: advancing to epoch 3 settles
    // epoch 0. Epoch 0 is a full PoW epoch at the decided
    // parameters (1,440 blocks, no transition yet), so its point
    // pool is 14,384 - 5*1,440 = 7,184 — the settled mint.
    s.epoch_points.insert((0, a), 10);
    // One PoW block reward (5) to `a`, bonded.
    s.credit_block_reward(&a, &pubkey_of(0xA1), Amount(5))
        .unwrap();
    s.advance_epoch(1, 1).unwrap();
    s.advance_epoch(2, 2).unwrap();
    s.advance_epoch(3, 3).unwrap();

    assert_eq!(s.issued_total, Amount(7_184 + 5));
    let br = reconcile(&s, 1_600_000);
    assert_eq!(br.issued, 7_189);
    // a: 1,000,000 + 7,184 settled; bonded 5 (the block reward).
    assert_eq!(br.balances, 1_600_000 + 7_184);
    assert_eq!(br.bonded, 5);
    assert_eq!(checked_accounted(&br), Some(1_600_000 + 7_189));
    assert!(
        br.balanced(),
        "the issued_total ledger must close the equation: {br:?}"
    );
    // The pre-field view still shows the old excess: 7,189 of
    // issuance with no term to hold it.
    let pre = reconcile_pre_field(&s, 1_600_000);
    assert!(!pre.balanced());
    assert_eq!(pre.excess, 7_189);
    assert_eq!(pre.missing, 0);
}

#[test]
fn forged_credit_is_detected_as_excess() {
    // An unexplained credit — e.g. a state-machine bug crediting
    // an account out of thin air — must show up as excess, not
    // silently balance. (Written directly into the state map:
    // this is the reconciler's tamper test, not a transition.)
    let (mut s, a, _, _) = genesis_state();
    s.accounts.get_mut(&a).unwrap().balance =
        Amount(s.balance(&a).0 + 1);
    let br = reconcile(&s, 1_600_000);
    assert!(!br.balanced(), "a forged credit must not reconcile: {br:?}");
    assert_eq!(br.excess, 1);
    assert_eq!(br.missing, 0);
}

#[test]
fn wrong_genesis_total_is_detected_as_missing() {
    // Reconciling against the wrong genesis figure (e.g. a
    // genesis file that does not match the chain) must fail
    // loudly with the exact shortfall named.
    let (s, _, _, _) = genesis_state();
    let br = reconcile(&s, 1_600_001);
    assert!(!br.balanced());
    assert_eq!(br.missing, 1);
    let br = reconcile(&s, 1_599_999);
    assert!(!br.balanced());
    assert_eq!(br.excess, 1);
}
