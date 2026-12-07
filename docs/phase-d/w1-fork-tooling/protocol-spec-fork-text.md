# PROTOCOL_SPEC.md text for the fork procedure (Phase D, W1 — ADR-096)

For the coordinator to integrate — DO NOT edit
PROTOCOL_SPEC.md directly from this file. Proposed placement:

- §6 (Genesis): append the fork-genesis paragraph after the
  public-testnet-genesis paragraph.
- §9 (Versioning and upgrades): replace the "Unresolved"
  paragraph's recovery half with the fork-procedure text
  (the immutability half stays as decided by ADR-056; this
  text only makes the already-decided fork executable).
- §2.5 (State): note the appended fields (the spec text there
  predates the Phase 12/13/Phase-D appends — `slashed_total`,
  emission parameters, epoch length, transition fields,
  `issued_total` — which `State::encode` already carries and
  the snapshot relies on). That §2.5 refresh is a separate
  spec-sync edit, not a protocol change; flagged here because
  the snapshot format is defined as "the canonical state
  encoding of §2.5 as implemented".

---

## §6 addition (after the public-testnet-genesis paragraph)

- **Fork genesis (Phase D, ADR-096):** a fork genesis carries
  the full exported state of the source chain at an agreed
  finalized height, as a `snapshot <hex>` line holding the
  canonical state encoding (`State::encode`, §2.5 as
  implemented — balances, nonces, validators, epoch, burns,
  tasks, claims, points, difficulty, epoch point buckets,
  bridge ledger, slashed total, emission parameters, epoch
  length, transition state, cumulative issuance). When a
  `snapshot` line is present, `fund`/`validator` lines MUST be
  absent (the snapshot already holds every balance and bond)
  and the node restores the decoded state instead of funding
  + bonding. The chain id is NOT part of the state encoding,
  so the restored state has the same state root under the
  fork's new chain id — a fork genesis is verified by
  rebuilding it and comparing its state root to the agreed
  root (`sicash-node verify-fork-genesis`). The four
  state-carried parameters (epoch length, halving interval,
  initial pool, transition thresholds S/H) are cross-checked
  against the file's `param` lines; a mismatch is an error.
  The fork chain restarts height numbering at 0 with the
  exported state as its genesis state. The snapshot format
  (`sicash-fork-snapshot/1`: source chain id, source height,
  source genesis params, state root, state bytes) is defined
  by the `export-state` command; a snapshot is only
  consumable by a node binary whose `State::encode` matches
  the writer's, so the fork announcement names the binary
  hash alongside the snapshot hash.

## §9 replacement text (recovery half; immutability per ADR-056 unchanged)

- **Recovery is a community-coordinated fork, executed with
  tooling (ADR-056, ADR-096).** There is no on-chain upgrade
  mechanism, no upgrade key, no auto-update, and no
  checkpointing authority to invoke — deliberately, because
  any of those would be the unilateral upgrade key B3
  forbids. The executable procedure is:
  1. Announce out-of-band: the fork height H (must be
     finalized on every operator's node), the new chain id
     (never the source chain's id — a chain is identified
     by its genesis), the new protocol version, and the
     fixed binary's hash.
  2. Every operator stops their node and exports the state
     at H (`sicash-node export-state --datadir <path>
     --height H --out snapshot.txt`), then publishes the
     snapshot's state root. All published roots must match;
     a mismatch means the operators disagree on the state
     at H and the fork does not proceed until it is
     resolved (compare heights and roots across operators
     first — a lone node frozen at a height is partitioned,
     not forked; see the deployment checklist).
  3. One operator builds the fork genesis
     (`sicash-node make-fork-genesis --snapshot
     snapshot.txt --chain-id <new> --out fork-genesis.txt`)
     and publishes it.
  4. Every operator verifies the published genesis against
     the agreed root and the snapshot
     (`sicash-node verify-fork-genesis --genesis
     fork-genesis.txt --state-root <root> --snapshot
     snapshot.txt`) BEFORE restarting. A failed verify is a
     stop: do not restart on an unverified genesis.
  5. Operators restart on the fork genesis with FRESH data
     directories (`sicash-node init --datadir <new>
     --chain-id <new> --genesis fork-genesis.txt`). Never
     reuse the old data directory or its `chain.log`: a
     fork genesis on an old log is a new chain wearing old
     history, and replay will reject it (height/chain-id
     mismatch) or, worse, silently mix histories.
  6. After restart, operators confirm the fork the same way
     they confirm any chain: heights and state roots agree
     across ≥2 operators, and balances match the snapshot.
- **Compromised cryptographic assumption** (SHA-256 or
  Ed25519 breaks; SECURITY_MODEL.md assumption 1): recovery
  is the same fork procedure, with a new signature/hash
  scheme and a new address derivation carried by the fixed
  binary, and the migration plan in the fork's genesis
  (existing balances carried over under the new scheme,
  with a claim path for key holders). The tooling above
  carries balances over; the claim path itself is a
  fork-announcement decision (a transform of the exported
  state), not a tooling default — the tooling never
  rewrites balances on its own.
- **No governance vote for upgrades.** An on-chain vote
  that could change the rules would be a privileged path
  (who counts the votes, who enacts the result). Rule
  changes happen by fork and by operators choosing which
  binary to run — the same mechanism as the recovery
  above, and the only one consistent with no-owner.
- **Known limitation:** the fork restarts height numbering
  at 0 while carrying the source `current_epoch`. Epochs
  are height-derived, so if the source height is past an
  epoch boundary, the fork's epoch does not advance until
  fork heights reach that epoch's range — settlements are
  delayed, not skipped. Prefer exporting within epoch 0
  for a clean fork, or accept the delay and say so in the
  announcement (ADR-096).
