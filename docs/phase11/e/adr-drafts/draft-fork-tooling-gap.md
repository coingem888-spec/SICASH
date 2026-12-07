# ADR DRAFT (Phase 11, Worker E) — Fork-recovery tooling gap: no state export / fork-genesis builder

- **Status:** DRAFT for the coordinator / Boss. Not decided, not
  implemented. This draft records a GAP found by exercising
  the procedure, not a design change.
- **Context:** ADR-056 decides recovery as a community-
  coordinated fork: operators agree out-of-band on a fixed
  binary (a new protocol version), "restart from an agreed
  height and state, and re-launch". The recovery exercise
  (Phase 11, Worker E, `docs/phase11/e/evidence.md`)
  exercised everything around that sentence — wrong-chain
  rejection, partition stall + heal by sync, wrong-version
  rejection — but NOT the sentence itself, because the
  sentence is not currently executable:
  - There is no command to **export the state at an agreed
    height** (balances, validator set, points/claims) from a
    running node or from `chain.log`. `chain.log` holds
    finalized blocks; replaying it rebuilds state, but
    nothing snapshots that state into a portable form.
  - There is no command to **build a fork genesis from
    exported state**. `scripts/make-public-genesis.sh`
    builds a genesis from operator-supplied pubkeys/funds,
    not from a state export — so "balances carried over in
    the fork's genesis" (ADR-056, crypto-compromise case)
    has no tooling behind it, and a hand-built carry-over
    genesis would be assembled by editing a text file.
  - There is no command to **verify the agreed state**
    independently: two operators can compare `status`
    `height:`/`state_root:` live, but there is no offline
    check of "this genesis file is exactly the state at
    (height H, root R)".
  - The fork itself is a Boss decision and was NOT executed
    in this exercise (correctly — it is a fresh public
    launch, prepared by another worker). The gap is that
    even after Boss decides, the operators would be doing
    the carry-over by hand.
- **Proposed decision:** before the deployment checklist
  presents the fork as an executable procedure, specify and
  build the tooling as a follow-up work item:
  1. `export-state --height H` (or equivalent): writes a
     deterministic snapshot of the state at finalized height
     H (balances, validators, claims/points as applicable),
     with the state root printed for agreement.
  2. `make-fork-genesis --state <snapshot> --chain-id <new>
     --protocol-version <new>`: builds the fork genesis
     from the snapshot; the new chain id and new protocol
     version are assigned by the fork announcement, not
     reused from the old chain.
  3. `verify-fork-genesis --genesis <file> --height H
     --state-root <hex>`: checks the genesis rebuilds to
     exactly the agreed state root.
  4. A checklist procedure naming who publishes what
     (snapshot hash, new chain id, new version, binary hash)
     and in what order, so operators can verify each other's
     artifacts before restarting.
- **Alternatives considered:**
  - *Hand-assemble the fork genesis from pubkeys/funds
    (current `make-public-genesis.sh` path):* works for a
    small validator set with known pubkeys, but does not
    carry over general balances/claims, and every entry is
    a manual transcription — the exact step where a mistake
    silently forks the fork.
  - *Replay `chain.log` instead of exporting state:* the
    new chain could start by replaying the old chain's log
    to height H and then continuing — but that is not a
    fork genesis, it is the old chain; the version/chain-id
    change needs a genesis boundary, which is what the
    export + builder provide.
  - *Leave the procedure as prose:* the current state.
    Acceptable while no fork is needed; dishonest the moment
    a fork is needed under time pressure.
- **Consequences / verification:**
  - No consensus change is implied by this draft; the
    tooling is operator-side. If the export format ever
    becomes consensus-visible (e.g. the fork genesis commits
    to the snapshot hash), that is a separate ADR.
  - Verification: a dry-run fork exercise on a local
    testnet — halt at height H, export state, build the
    fork genesis with a new chain id + version, launch the
    fork network, and assert the fork's genesis state root
    equals the agreed root and balances match the snapshot.
    That dry run is NOT this exercise (it needs the tooling
    first, and the launch decision is Boss's).
- **Open:** the snapshot format (reuse the genesis text
  format or a canonical binary encoding); whether claims/
  points carry over in a fork or only balances + validator
  set (a Boss-level semantic choice — a fork that drops
  points changes the reward ledger, and that must be decided
  in the fork announcement, not by the tooling).
