# ADR DRAFT (Phase 11, worker C — for the coordinator to number and merge)

## Cumulative slashed total in State, so supply reconciliation closes after a slash

- **Status:** DRAFT, unnumbered (2026-11-28, Phase 11 worker C).
- **Context:** `slash_validator` and `slash_unbonding` destroy
  stake and credit it to no account and no burn ledger
  (ADR-012/ADR-023). The state keeps no cumulative total of what
  slashes destroyed. Phase 11 item 12 proved the consequence with
  a passing test (`slash_breaks_state_only_reconciliation_by_
  exactly_the_slashed_amount` in
  `crates/sicash-node/tests/supply_reconcile.rs`): after slashes
  of 10,000 bonded + 5,000 unbonding, state-only reconciliation
  is short by exactly 15,000, and no state field can close it.
  The only way to close it today is to replay slash receipts
  from `chain.log`, which is an operator procedure, not a state
  property. The supply equation is otherwise complete
  (genesis = balances + bonded + unbonding + burns + bridge
  locked), so the slash term is the single hole.
- **Decision (proposed):** add a cumulative `slashed_total:
  Amount` to `State` (alongside `burns`), incremented by exactly
  the slashed amount in both `slash_validator` and
  `slash_unbonding`, and committed to by the state root like the
  burn ledgers. The supply equation gains one term:
  `genesis_total = balances + bonded + unbonding + burns +
  bridge_locked + slashed_total`. The reconciler (test +
  `scripts/supply-reconcile.sh`) then takes `--slashed` from
  state instead of from the operator.
- **Consequences:**
  - This is a state-encoding / state-root change: the new field
    must be added to the canonical state encoding, and existing
    chains (including the public testnet) cannot adopt it
    in place — it lands with the next genesis / protocol
    version, like any state-shape change. It must NOT be
    back-filled by guessing.
  - The field starts at zero at genesis; a slash of zero is
    already rejected, so the increment is always positive.
  - `slash_unbonding` on already-returned stake stays
    impossible (ADR-023): the ledger counts destroyed stake
    only, never spendable balances.
  - Test: extend `supply_reconcile.rs` so the slash scenario
    reconciles balanced with `slashed_total == 15,000`, and the
    old shortfall test becomes the regression test for the
    field's absence.
- **Alternatives considered:**
  - *Leave the gap; reconcile slashes from `chain.log` receipts
    (operator procedure):* rejected as the permanent answer —
    receipts are per-event and the log is local node storage,
    not consensus state; two nodes with different log retention
    would reconcile differently. Kept as the interim procedure
    until this lands.
  - *Route slashes through the burn ledgers (e.g. a fourth
    `BurnCategory::Slash`):* rejected — a slash is not a burn
    (different rules, different authorization, different
    meaning); merging them would corrupt the burn ledgers'
    semantics (ADR-023 keeps them separate by construction).
  - *Do nothing; slashes are rare:* rejected — rarity is not a
    reason to leave the supply equation uncloseable; the first
    real slash on a live chain would produce an unexplained
    remainder with no in-state answer.
- **Out of scope for this draft:** the RPC observability gap
  (no `list_accounts`, no burns/slash endpoint — the script can
  only sum addresses it is told about) is a separate follow-up;
  it does not change the state and should not be bundled into
  this state change.
