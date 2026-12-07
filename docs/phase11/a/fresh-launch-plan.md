# Fresh public launch plan for the Phase 10 binary — PROPOSAL

**Status: PROPOSAL ONLY. Nothing in this document has been
executed. No launch, no deploy, no new chain exists. Every step
below needs Boss's explicit approval before it happens.**

## Why a fresh launch is needed at all

The live public testnet launched 2026-11-28 (bootstrap
`147.5.119.52:9333`, chain id `6001401926297059330`, genesis
`docs/testnet/genesis-launch-2026-11-28.txt`) runs the
**pre-Phase-10 binary**: plain-TCP transport, version-less
headers.

The Phase 10 binary speaks a different wire protocol **by
design**:

- mutual TLS on every byte (ADR-049), certificate key bound
  to the peer's Hello key;
- `PROTOCOL_VERSION = 1` (B3), and a Hello with any other
  version is rejected at the handshake
  (`crates/sicash-networking/src/lib.rs`: `check_protocol_version`
  returns `unsupported protocol version … (this node speaks 1)`,
  and the version is part of the signed Hello payload, so it
  cannot be downgraded in transit).

A Phase 10 node therefore **cannot peer with the live
bootstrap**, and the live bootstrap cannot be upgraded in
place — swapping its binary would fork it off its own chain
(the new binary would reject every old peer and every old
block header, which carries no version field). The 28/11
chain is a dead end for the current code. The only honest
path to a public testnet on the Phase 10 binary is a **new
chain**: new genesis, new bootstrap, new chain id.

This was verified locally, not against the live bootstrap:
`scripts/phase11-independent-sync.sh` proves a fresh node
syncs from a fresh Phase 10 bootstrap on localhost; the live
bootstrap was not touched, dialled, or tested.

## What the fresh launch is

- A **new public testnet chain** on the Phase 10 binary.
- New genesis (temporary validator set, faucet TEST —
  same rules as ADR-047: worthless by design, no mainnet,
  no founder set).
- New bootstrap node running the Phase 10 binary.
- **New chain id** — see the decision below; reusing
  `6001401926297059330` is NOT acceptable.
- The 28/11 chain is **abandoned, not migrated**: no state
  migration, no token carry-over, no validator carry-over.
  Testnet tokens are worthless; operators re-join from
  nothing (exactly what `phase11-independent-sync.sh`
  proves works).

## Decision required before anything else (Boss)

1. **Approve the fresh launch at all** — or keep the 28/11
   chain running on the old binary and defer Phase 10
   publicly. There is no middle option (no in-place upgrade).
2. **Chain id**: a new suffix is required. Signatures are
   chain-bound only by chain id, so reusing
   `6001401926297059330` with a different genesis would let
   a transaction signed for the old chain verify on the new
   one (cross-chain replay). Recommendation: suffix `0x03`
   → chain id `6001401926297059331`
   (`0x5349434153480003`), as a new protocol constant with
   a pinning test, mirroring ADR-047. This is a code change
   (implementer work), not a config edit.
3. **Bootstrap host** (Q-21): same host wiped and
   redeployed, or a different host. The 28/11 bootstrap is
   `147.5.119.52` (Oracle Toronto, `sicash-bootstrap`).
   Whoever operates it needs the Phase 10 binary deployed
   and the old data directory wiped (a new chain must not
   reuse old chain state).
4. **Launch date / announcement channel.**
5. **Old chain fate**: recommendation — stop the old
   bootstrap when the new one launches, so two chains never
   share the name "SICASH public testnet" at once. Keeping
   it running invites operators onto a dead chain.

## Launch steps (in order, after approval)

1. Code: add the new chain-id constant (suffix `0x03`),
   pin it with a test, and verify `cargo test` passes.
   (`make-public-genesis.sh` hard-codes the public chain id
   — update it to the new id at the same time.)
2. Build the Phase 10 binary; confirm the exact commit
   (record it in the launch record).
3. On the bootstrap host: wipe the old data directory,
   deploy the binary, `init --chain-id <new-id> --faucet`,
   generate the genesis with
   `scripts/make-public-genesis.sh --validator <real-pubkey>:<stake>
   --faucet <faucet-address>` from the real bootstrap
   validators' keys.
4. Validate the genesis the way the generator does
   (temporary `init` must accept it) and run
   `scripts/phase11-genesis-check.sh` against the recorded
   launch inputs.
5. Start the bootstrap; confirm it finalizes alone
   (single validator = 100% stake finalizes solo — proven
   locally in Phase 11 item 9).
6. Publish, as a NEW chain (never as an update to the old
   one): the genesis file (new file, keep
   `genesis-launch-2026-11-28.txt` as history), the
   bootstrap address (update `docs/testnet/bootstrap.txt`),
   the chain id, the faucet address. Announce that testnet
   tokens are worthless and there is no mainnet
   (`docs/testnet/DEPLOYMENT_CHECKLIST.md` §2).
7. Verify from outside: a second node on a different
   machine joins via the published bootstrap and reaches
   the same height and state root
   (`docs/testnet/JOIN.md`; the local proof is
   `scripts/phase11-independent-sync.sh`).
8. Confirm at least one external validator bonds and
   proposes (DEPLOYMENT_CHECKLIST §2) — otherwise the set
   never grows past the temporary bootstrap set.
9. Daily monitoring pass (`docs/testnet/MONITORING.md`).

## What is deliberately NOT in this plan

- No mainnet values, no mainnet date, no mainnet genesis.
  The fair-launch bootstrap (B1) is still unsolved and
  still gates mainnet (ADR-047).
- No migration tooling: a re-genesis is a new chain by
  definition (DEPLOYMENT_CHECKLIST §3).
- No change to the 28/11 chain's files: the old genesis
  and bootstrap address stay in the repo as history.

## Open points

- The exact new chain-id suffix (`0x03` recommended, not
  decided) and the host decision (Q-21) are Boss's calls.
- Whether the old bootstrap stays up during a transition
  window (recommendation above: no).
- The launch announcement text and channel are not drafted
  here.
