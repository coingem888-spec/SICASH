# ADR DRAFT — Fresh public-testnet launch for the Phase 10 binary; the 2026-11-28 chain cannot be upgraded in place

- **Status:** DRAFT (Phase 11, Worker A) — for the
  coordinator to number and merge; Boss decision required
  before any launch step.
- **Context:** the live public testnet launched 2026-11-28
  (bootstrap `147.5.119.52:9333`, chain id
  `6001401926297059330`) runs the pre-Phase-10 binary:
  plain TCP, version-less headers. Phase 10 changed the
  wire protocol by design: mutual TLS on every byte
  (ADR-049, certificate key bound to the Hello key) and
  `PROTOCOL_VERSION = 1` (B3), with any other version
  rejected at the handshake
  (`crates/sicash-networking/src/lib.rs`,
  `check_protocol_version`). A Phase 10 node cannot peer
  with the live bootstrap, and swapping the bootstrap's
  binary would fork it off its own chain (old peers and
  old version-less headers are rejected, not translated).
- **Decision (proposed):**
  - The 28/11 chain is a dead end for the current code.
    A public testnet on the Phase 10 binary requires a
    fresh chain: new genesis, new bootstrap, new chain id.
  - The new chain id MUST differ from
    `6001401926297059330`: signatures are chain-bound only
    by chain id, so reusing the id with a different genesis
    would allow cross-chain replay of old-chain
    transactions on the new chain. Recommended: suffix
    `0x03` → `6001401926297059331`, as a new protocol
    constant with a pinning test, mirroring ADR-047.
  - The 28/11 chain is abandoned, not migrated: no state
    migration, no token or validator carry-over. Its
    genesis file and bootstrap address stay in the repo as
    history.
  - Recommendation (Boss decides): stop the old bootstrap
    when the new one launches, so two chains never share
    the name "SICASH public testnet".
- **Consequences:** the fresh launch follows
  `docs/phase11/a/fresh-launch-plan.md` (proposal) and the
  existing launch docs (`DEPLOYMENT_CHECKLIST.md` §2,
  `JOIN.md`, `MONITORING.md`); the local proofs for the
  procedure are `scripts/phase11-genesis-check.sh` and
  `scripts/phase11-independent-sync.sh`. No mainnet values
  are set by this decision; B1 still gates mainnet.
