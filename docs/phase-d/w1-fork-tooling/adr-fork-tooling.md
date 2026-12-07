# ADR-096 — Phase D (W1): fork tooling — `export-state`, fork-genesis builder, `verify-fork-genesis` (G4)

- **Status:** accepted (2026-12-01, Phase D worker W1,
  implementer decision). No mainnet value is decided here.
  Closes gap G4 (Phase 11). Numbered ADR-096 by the coordinator
  at integration (this file was written as ADR-095; W3 had also
  claimed 095 provisionally for Q-09, which became ADR-098).
- **Context:** ADR-056 decides recovery as a community-
  coordinated fork: operators agree out-of-band on a fixed
  binary (a new protocol version), "restart from an agreed
  height and state, and re-launch". The Phase 11 recovery
  exercise (Worker E, `docs/phase11/e/evidence.md`) exercised
  everything around that sentence — wrong-chain rejection,
  partition stall + heal by sync, wrong-version rejection —
  but NOT the sentence itself, because it was not executable:
  no command exported the state at an agreed height, no
  command built a fork genesis from exported state
  (`scripts/make-public-genesis.sh` builds from operator-
  supplied pubkeys/funds, not from state), and no command
  verified the agreed state offline. The gap draft
  (`docs/phase11/e/adr-drafts/draft-fork-tooling-gap.md`)
  proposed the three commands; this ADR specifies and builds
  them. No consensus change is implied: the tooling is
  operator-side.
- **Decision:**
  1. **`export-state --datadir <path> --height <n>
     --out <file>`** (`crates/sicash-node/src/fork.rs`,
     `export_state_at`): replays the node's `chain.log` onto
     its genesis state exactly the way `RealNode::replay`
     does — same `State::apply_block` path, same evidence
     slashes in the same order, each evidence key at most
     once — and writes a snapshot of the state at height `n`.
     The height must be finalized (`chain.log` holds
     finalized blocks only) and present in the log
     (`0..=tip`); a height beyond the tip is an error that
     prints the tip. The node MUST be stopped first: there is
     no lock file, and exporting from a live node can read a
     log mid-append. A torn tail in the log is an error, not
     a silent truncation — the operator re-runs export after
     the node re-syncs those heights.
  2. **Snapshot format** (`sicash-fork-snapshot/1`,
     line-based like the genesis file):
     ```text
     format = sicash-fork-snapshot/1
     source_chain_id = <dec>
     source_height = <dec>
     param <name> <value>          # source genesis params (11 lines)
     state_root = <hex>            # SHA-256 of the `state` bytes
     state = <hex>                 # canonical State::encode() bytes
     ```
     The snapshot carries the FULL canonical state encoding
     (`State::encode`, PROTOCOL_SPEC.md §2.5 as implemented),
     not a `fund`/`validator` subset. Only the full encoding
     rebuilds to the same state root: a fund/validator-only
     genesis silently drops nonces, points, claims, tasks,
     burns, and the bridge ledger, and the fork would start
     from a different root with replayable transactions (a
     reset nonce re-admits already-applied transactions).
     The chain id is NOT part of the state encoding, so the
     same bytes rebuild to the same root under the new chain
     id — that is what makes `verify` a meaningful equality
     check across the fork boundary. The snapshot also
     carries the source chain's 11 genesis parameters, so
     the parameters the state does NOT carry (minimum bond,
     validator cap, burn, windows) survive the fork
     unchanged.
  3. **`make-fork-genesis --snapshot <file>
     --chain-id <n> --out <file>`**: builds a fork genesis
     from the snapshot under a NEW chain id. Refuses a new
     chain id equal to the source id or zero — a fork that
     reuses the old chain id is a silent split of the old
     chain, not a fork (ADR-056: a chain is identified by
     its genesis). Refuses a snapshot whose recorded
     `state_root` does not match SHA-256 of its `state`
     bytes, or whose bytes do not round-trip through decode
     + re-encode (non-canonical bytes are rejected, never
     trusted). The new protocol version is NOT stamped in
     the file: the version is carried by the fixed binary
     the fork announcement names (ADR-056); the genesis
     carries the state, the binary carries the rules.
  4. **Fork-genesis form: a `snapshot <hex>` line in the
     genesis file** (`crates/sicash-node/src/genesis.rs`).
     When present, `fund`/`validator` lines MUST be absent
     (the snapshot already holds every balance and bond —
     mixing the two would be ambiguous; parse is an error),
     and `TestnetGenesis::into_state` restores the decoded
     state instead of funding + bonding. The four
     state-carried parameters (epoch length, halving
     interval, initial pool, transition thresholds S/H) are
     cross-checked against the file's `param` lines; a
     mismatch is an error, never silently resolved in
     either direction. The fork chain restarts height
     numbering at 0 with the exported state as its genesis
     state; the source height is recorded in the snapshot
     header for audit only.
  5. **`verify-fork-genesis --genesis <file>
     --state-root <hex> [--snapshot <file>]`**: checks the
     genesis builds to exactly the agreed state root, and
     (with `--snapshot`) that it carries exactly that
     snapshot's state bytes and that the snapshot's recorded
     root matches the expected root. Prints PASS on success;
     any mismatch names expected vs got and exits failure.
     This is the check operators run on each other's
     artifacts before restarting — two operators who agree
     on (height H, root R) can each verify the same genesis
     file offline, with no node running.
  6. **Decoder** (`fork::decode_state`): the exact inverse
     of `State::encode`, field for field, reusing core's
     existing decoders where they exist
     (`ValidatorRecord::decode_from`,
     `BridgeLedger::decode_from`,
     `TaskSpec::decode_from`,
     `sicash_core::modules::decode_task_record`'s
     streaming form for tasks) and mirroring
     `ClaimRecord::encode` field for field for claims
     (core has no claim decoder — state is rebuilt by
     replay, never by loading serialized state). Trailing
     bytes are an error. The decoder tracks
     `State::encode`'s append-only rule: a later phase that
     appends a field must extend this decoder in the same
     position, and the decode + re-encode check catches any
     drift loudly (a fork that silently rebuilt a different
     state would be worse than no fork tooling at all).
     At writing time the layout includes the Phase D
     `issued_total` ledger (W6) appended last; the decoder
     reads it as the final field.
  7. **What is NOT decided here:** whether claims/points
     carry over in a fork — they DO, mechanically (the full
     encoding carries them), because dropping them would
     silently rewrite the reward ledger; a fork announcement
     that wants them dropped must say so explicitly and the
     tooling would need a separate, announced transform
     (not built here). Q-22 (PoS validator incentive after
     transition) and the auto-bonded unbonding terms are
     untouched. No fork of any live chain was executed: the
     tooling is exercised only on a local testnet (below).
- **Alternatives considered:**
  - *Hand-assemble the fork genesis from pubkeys/funds
    (current `make-public-genesis.sh` path):* works for a
    small validator set with known pubkeys, but does not
    carry over general balances/claims, and every entry is
    a manual transcription — the exact step where a mistake
    silently forks the fork. Rejected as the mechanism;
    `make-public-genesis.sh` stays the fresh-launch path.
  - *Replay `chain.log` instead of exporting state:* the
    new chain could start by replaying the old chain's log
    to height H and then continuing — but that is not a
    fork genesis, it is the old chain; the version/chain-id
    change needs a genesis boundary, which is what the
    export + builder provide. Rejected.
  - *Snapshot as a fund/validator-only genesis (balances +
    bonds only):* simpler and human-readable, but the
    rebuilt state root differs from the agreed root (nonces
    reset, points/claims/tasks/burns/bridge dropped), so
    `verify` could never be an equality check — the one
    property that makes the procedure trustworthy. Rejected.
  - *Leave the procedure as prose:* the pre-existing state.
    Acceptable while no fork is needed; dishonest the
    moment a fork is needed under time pressure. Rejected
    by building the tooling.
- **Consequences / verification:**
  - No consensus, networking, mining, or state-machine
    change. `genesis.rs` gains one optional line type;
    `node.rs` gains one struct-literal field (`snapshot:
    None` for the no-genesis-file path); `main.rs` gains
    three CLI commands; `fork.rs` is new. Core, consensus,
    networking, and the modules/bridge crates are untouched.
  - Unit tests (`fork::tests`, release): canonical
    decode round-trips a rich synthetic state (accounts
    with nonces, validators with unbonding stake, tasks,
    claims, points, epoch point buckets, burns, slashed
    total, issuance, transition fired); decode rejects
    trailing bytes and truncation; snapshot render/parse
    round-trips and its root check catches tampered bytes
    and a tampered recorded root; a fork genesis built from
    a snapshot verifies to the same root under a new chain
    id; building with the source chain id (or zero) is
    refused; verify catches a wrong expected root and a
    mismatched snapshot; a snapshot genesis with fund lines
    is a parse error.
  - End-to-end exercise (`scripts/fork-testnet.sh`,
    release binary, localhost only, ports 9633+/9743+ —
    never the live Part D ports): 4-node source chain
    finalizes to height 6; all nodes stop; export state
    at finalized height 5 from node 0; build a fork genesis
    with a new chain id; verify it to the exported root
    (with and without `--snapshot`); init 4 fresh nodes on
    the fork genesis; all finalize to height 3 and agree on
    the state root; fork node 0's balance matches the
    snapshot (999900). Negative checks in the same run:
    export refuses a height beyond the tip, building with
    the source chain id is refused, verify rejects a wrong
    root. Passing run 2026-12-01: source root
    `4f759b36…88b169`, fork root `cd57d0c8…cd13c03`;
    artifacts in `docs/phase-d/w1-fork-tooling/evidence/`.
    4 nodes (not 2) because a 2-node chain needs 2-of-2
    votes every height and finalizes ~30 s/height on this
    VM (measured); even 4-node finalization varies with VM
    CPU contention — one run stalled at height 4 for 138 s
    (rounds to 70, competing mined proposals) and passed on
    re-run. See the script's PASS/FAIL output; the run's
    temp dir is kept on failure.
  - **Known limitations (open, not hidden):**
    - *Epoch clock vs restarted heights:* the fork
      restarts height numbering at 0 while carrying the
      source `current_epoch`. Epochs are height-derived
      (`advance_to_height` only moves forward), so if the
      source height is past an epoch boundary, the fork's
      epoch does not advance until fork heights reach that
      epoch's range — settlements are delayed, not skipped.
      Prefer exporting within epoch 0 for a clean fork, or
      accept the delay and say so in the announcement.
    - *Claim verified in epoch 0:* the canonical encoding
      stores `verified_epoch` as `u64` with `0` = `None`
      (pre-existing, core), so such a claim decodes as
      never-verified. `points_awarded` round-trips exactly
      (the economically material field); only the dispute-
      window anchor is affected.
    - *Snapshot is binary-versioned, not self-describing:*
      a snapshot is only consumable by a node binary whose
      `State::encode` matches the writer's. The fork
      announcement must name the binary hash alongside the
      snapshot hash; operators verify with that binary.
    - *Error carrier wart:* core's `StateError` has no
      generic genesis variant, so a snapshot failure inside
      `TestnetGenesis::into_state` is reported as
      `InvalidTransaction(InvalidTaskSpec(..))`. The real
      gate is the parse-time check in
      `parse_with_params`, which returns the full
      `GenesisError::Parse` detail; a failure in
      `into_state` would mean the bytes changed between
      parse and build. A future core change adding a
      generic variant should re-carry this error.
    - *Export has no lock file:* it trusts the operator to
      stop the node first. A future hardening step could
      refuse when the node's RPC answers, but that would
      couple an offline command to a live service; not done
      here.
- **Fork procedure (operator checklist):** the
  coordinator integrates the procedure into
  `docs/testnet/DEPLOYMENT_CHECKLIST.md` §3 and
  PROTOCOL_SPEC.md §6/§9 from
  `docs/phase-d/w1-fork-tooling/protocol-spec-fork-text.md`
  (same directory as this ADR). In short: (1) announce the
  fork height H (finalized), the new chain id, the new
  protocol version + fixed binary hash; (2) every operator
  stops their node, exports at H, and publishes the
  snapshot hash — all hashes must match; (3) one operator
  builds the fork genesis and publishes it; (4) every
  operator runs `verify-fork-genesis` against the agreed
  root (and the snapshot) before restarting; (5) operators
  restart on the fork genesis with fresh data dirs
  (never reusing the old `chain.log` — a fork genesis on
  an old data dir is a new chain wearing old history).
