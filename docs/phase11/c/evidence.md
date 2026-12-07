# Phase 11 — Worker C evidence

Scope: SWU rules (B4, checklist item 6) + supply accounting
(checklist item 12). Repo `~/workspace/sicash/`, HEAD `2741298`,
clean tree at start; no remote, no push, no GitHub. Live
bootstrap `147.5.119.52:9333` NOT touched, nothing launched,
no mainnet values decided.

Files created by this worker (only):
- `crates/sicash-node/tests/supply_reconcile.rs` (new)
- `scripts/supply-reconcile.sh` (new)
- `docs/phase11/c/evidence.md` (this file)
- `docs/phase11/c/supply-live-run.log` (full live-run output)
- `docs/phase11/c/adr-drafts/adr-draft-cumulative-slash-ledger.md`
  (draft for the coordinator to number/merge)

No other file was edited. `crates/sicash-core/src/modules.rs`
was NOT changed (see item 6: no new task kind — deliberate).

---

## Item 6 — SWU rules (B4)

**Status: OPEN (not resolved).** The framework is verified
still holding; the general problem is not solved, and this
worker does not claim otherwise.

### Evidence — tests run

```
cargo test -p sicash-core -p sicash-modules -p sicash-economics
  sicash-core:       179 passed, 0 failed
  sicash-economics:   15 passed, 0 failed
  sicash-modules:     20 passed, 0 failed
```

Full in-scope suite (run after the supply work, to confirm
nothing regressed):

```
cargo test -p sicash-core -p sicash-modules -p sicash-economics -p sicash-node
  core 179, economics 15, modules 20, node 58 unit +
  bond_end_to_end 1, bond_single_node 1,
  module_worker_end_to_end 1, unix_socket_rpc 1,
  supply_reconcile 7 — all pass, 0 failed
```

(Baseline at Phase 10 was 403 workspace tests; the coordinator
runs the full workspace suite at integration — this worker ran
only its own crates, per the brief.)

### What IS implemented and still holds (re-read, not re-decided)

- Framework: task registry, claim lifecycle, one verification
  adapter per task kind, SWU/points accounting (1 verified claim
  = 1 point), disputes, two-layer replay protection (nonce +
  claim-id derivation), self-approval rejected, relay claims
  rejected never awarded (ADR-019–ADR-022, PROTOCOL_SPEC §10).
- Six awardable task kinds, all by the same cheap pattern —
  one hash against a committed expected output, adapter never
  recomputes (ADR-020): hash-puzzle, known-answer (3 fixed
  functions: iterated hash, sum-of-squares, Fibonacci),
  benchmark, data-transform, storage-retrieve (small data),
  pre-committed AI inference. Relay is a seventh kind whose
  adapter always returns `UnsupportedKind`.
- Phase 5 additions still in place: difficulty floor (ADR-026),
  dispute window 2 epochs (ADR-028), verifier incentives
  defined + simulated, no on-chain payout path (ADR-029),
  per-epoch point accounting (ADR-030).

### The honest boundary (B4, still open)

1. **Arbitrary AI work is unverifiable.** No verification
   method exists for open-ended inference or any task without a
   cheaply checkable output. This is the B4 limit itself (Q-08),
   not an implementation gap. AI inference counts only where
   pre-committed (fixed model/prompt/seed + committed output
   hash) — the protocol verifies the output matches the
   commitment, never that a model ran.
2. **Correctness is verified, not performance.** The protocol
   cannot tell copied output from computed output (ADR-020).
   One-task-one-point + first-solver-wins are structural
   mitigations, not a solution. A `CopiedEvidence` dispute is
   recorded but never adjudicated (ADR-022) — the protocol does
   not pretend to decide it.
3. **No resource-differentiated SWU.** SWU = 1 per verified
   claim for every kind, regardless of difficulty (ADR-021).
   Resource-differentiated SWU is a B5 economics decision, not
   an implementation detail.
4. **No anti-collusion controls beyond the point rule.** A
   requester solving their own task earns the point — legitimate
   work under the rule, not collusion the protocol can detect.
   The simulator quantifies the concentration this causes (5 of
   50 operators taking the majority of points) without solving
   it.
5. **Third-party modules stay gated** (Q-19/ADR-054): the
   isolated process-runner exists, but there is still no
   code-loading/distribution story and no filesystem sandbox,
   so no foreign module is consensus-visible. The promotion
   rule stands: a module becomes consensus-visible only by code
   change + ADR + review (ADR-037).

### Decision: no new task kind was implemented

I considered adding a seventh cheap-verifiable kind (e.g. a
Merkle-inclusion or sort-check adapter). I did NOT do it, for
a recorded reason: any such kind would be another instance of
the already-solved hash-commitment pattern (ADR-020), while
requiring a consensus-encoding change (`TaskKind`/`TaskParams`
tag), a new adapter + manifest + builtin-registry promotion
(ADR-037 code change + ADR + spec update), and it would move
none of the four open sub-questions above. That is framework
expansion, not a genuine improvement, and the brief forbids
it. ZK proofs of execution — the one method that could widen
the task set — were explicitly deferred to Phase 10 research
in ADR-020 and were not implemented in Phase 10. **Leaving B4
open with the boundary documented is the correct outcome.**
`modules.rs` is untouched.

### Still open

- B4 as a whole: arbitrary AI work, copy-vs-compute,
  resource-differentiated SWU, anti-collusion. All four need a
  Boss-level decision / new verification method, not more
  adapters of the same pattern.

---

## Item 12 — Supply accounting

**Status: IMPLEMENTED.** Reconciliation tooling exists in two
forms (in-process reference + operator script), both fail
loudly on any mismatch, and both were exercised — including
their failure paths.

### The equation (established from the code, not assumed)

There is NO issuance on the transaction path: no mint
transaction, no reward payout, points not convertible to
tokens (ADR-021, B5). The only supply that ever exists is the
genesis allocation, and every later transition only moves it
between buckets or destroys it:

```
genesis_total
  = SUM(all account balances)
  + SUM(all bonded stake)
  + SUM(all unbonding stake)
  + total burned (mining + fee + bridge ledgers)
  + bridge locked native (still native supply, just locked)
```

Verified in source: `State::bond` (balance → bonded),
`unbond`/`complete_unbond` (bonded → locked → balance),
`apply_burn` (balance → burn ledger, per category),
`apply_bridge_op` Lock (balance → `locked_total`),
Release (locked → balance), slashes (bonded/unbonding →
destroyed, no ledger). Faucet drips are ordinary `Transfer`s
from a genesis-funded account (ADR-046) — they move supply,
never create it, so they need no term. Wrapped bridge balances
are a separate token and never enter the equation (ADR-040).

### Deliverable 1 — Rust integration test

`crates/sicash-node/tests/supply_reconcile.rs` — 7 tests, all
passing (`cargo test -p sicash-node --test supply_reconcile`:
7 passed, 0 failed). The `reconcile()` helper sums every
bucket from `State` and reports the remainder split into
`missing` / `excess`, so a mismatch is never hidden by signed
arithmetic.

| Test | What it proves |
|---|---|
| `genesis_only_reconciles` | Genesis state closes exactly (1,600,000). |
| `transfers_bonds_burns_bridge_lock_and_unbond_reconcile` | Full scenario closes: balances 1,480,000 + bonded 60,000 + burns 10,000 (5,000 mining / 3,000 fee / 2,000 bridge) + bridge locked 50,000 = 1,600,000. |
| `unbonding_stake_is_counted_while_locked` | Locked unbonding stake counts as supply (60,000 bonded + 40,000 unbonding). |
| `wrapped_balances_never_enter_native_supply` | 123,456 wrapped minted does not move the native equation. |
| `slash_breaks_state_only_reconciliation_by_exactly_the_slashed_amount` | After slashing 10,000 bonded + 5,000 unbonding, the remainder is exactly `missing = 15,000` and the burn ledgers are still zero — the gap is measured, not assumed. |
| `forged_credit_is_detected_as_excess` | A +1 credit injected into an account shows as `excess = 1`. |
| `wrong_genesis_total_is_detected_as_missing` | Reconciling against a wrong genesis figure fails with the exact shortfall (±1). |

### Deliverable 2 — operator script

`scripts/supply-reconcile.sh` — runs the same equation against
a live node over the CLI (`account` → `balance: N`,
`validator` → `bonded_stake:` / `unbonding_stake:`,
`status` → `height:` / `state_root:`, all plain text, never
parsed as JSON). Exit 0 + `SUPPLY OK` when it closes; exit 1
+ `SUPPLY MISMATCH: missing/excess N` naming the remainder
when it does not; any unreadable value is also a failure,
never a silent zero. Final arithmetic is exact (python3
arbitrary-precision integers).

### Live testnet run (under `flock /tmp/sicash-testnet.lock`)

Driver: `/tmp/sicash-supply-live.sh` (scratch, not a repo
deliverable). 4-node local testnet, dev chain id, genesis
4×1,000,000 + 4×1,000 (agents) + 50,000 (faucet) = 4,054,000;
validators bonded 100 each. Faucet dripped 1,000 TEST to a
fresh address; node0 transferred 2,500 to another fresh
address; both settled. Full log:
`docs/phase11/c/supply-live-run.log`.

- **Run 1 — full address list: `SUPPLY OK`, exit 0.**
  At height 11, state root
  `1399c726…196cd1f`: balances 4,053,600 + bonded 400 +
  unbonding 0 + burns 0 + bridge locked 0 + slashed 0 =
  4,054,000 = genesis. (Node0 balance 997,400 =
  1,000,000 − 100 bonded − 2,500 transferred; faucet 49,000;
  recipients 1,000 + 2,500.)
- **Run 2 — recipients omitted from `--addresses`:
  `SUPPLY MISMATCH: missing 3500`, exit 1.** The script
  reports exactly the unlisted 1,000 + 2,500.
- **Run 3 — genesis tampered +1 on the first fund line:
  `SUPPLY MISMATCH: missing 1` (genesis 4,054,001 vs accounted
  4,054,000), exit 1.** A wrong genesis file is caught with
  the exact shortfall.
- State root identical across runs 1–3 (no further transitions
  after settlement), as expected.

### Paper check — launch genesis (no live query; bootstrap untouched)

`docs/testnet/genesis-launch-2026-11-28.txt`: fund
`bc0aab7c…acef0` 1,000,000; validator
`5fed1c9b…9a17d` stake 100; fund `7d496ed8…283ee`
(faucet) 1,000,000. Genesis total 2,000,000.

- Verified by recomputation: the validator pubkey derives to
  exactly the funded address (`SHA-256(b"sicash-address-v1" ||
  pubkey)` = `bc0aab7c…acef0`) — the genesis file is
  self-consistent.
- At launch: balances 999,900 + 1,000,000 + bonded 100 =
  2,000,000 ✓.
- After the one settled faucet drip recorded in Q-21 (1,000
  TEST): 999,900 + 100 + 999,000 + 1,000 = 2,000,000 ✓.

### Honest limits (not hidden)

1. **Slashes leave a state-only remainder.** A slash destroys
   stake with no cumulative ledger in `State` (ADR-012/ADR-023),
   so after any slash the equation is short by exactly the
   slashed amount and only the block-log slash receipts can
   close it. Pinned by test (see above). Proposed fix is in the
   ADR draft
   (`docs/phase11/c/adr-drafts/adr-draft-cumulative-slash-ledger.md`):
   a cumulative `slashed_total` in `State`, committed by the
   state root — a state-encoding change, so it lands with the
   next genesis/protocol version, never back-filled.
2. **Burns have no transaction path yet.** `State::apply_burn`
   exists as a primitive but no `TxBody` carries a burn, so on
   a live node the burn ledgers are always 0. The burn term is
   exercised in-process only; `--burns` on the script is
   operator-supplied for the day a burn transaction exists.
3. **Script coverage is address-list-bound.** The RPC has no
   `list_accounts` method and no burns/slash endpoint, so the
   script can only sum addresses it is told about (genesis
   funds, genesis validators, `--addresses` file). An address
   nobody lists is invisible to it — run 2 demonstrates the
   failure mode, which is loud, not silent. The in-process
   test covers the full state; the script covers what an
   operator can observe from outside.
4. **The paper check verifies launch accounting, not the live
   chain's current supply.** The live bootstrap was not queried
   (forbidden) and has run since 28/11; further drips may have
   happened, the drip recipient's address is not recorded in
   Q-21, and `faucet-state.txt` lives on the bootstrap machine,
   not here. A current-supply check of the public testnet needs
   the faucet records from that machine plus its full recipient
   list — it cannot be done from this VM.

### Still open

- Cumulative slash ledger (ADR draft filed, needs coordinator
  numbering + a decision on the state-encoding change).
- RPC observability follow-up (list-accounts and/or a
  supply/burns endpoint) — separate from the slash-ledger
  change; not implemented here (outside this worker's file
  ownership).
- No mainnet supply values exist or were decided; nothing here
  is a mainnet figure.
