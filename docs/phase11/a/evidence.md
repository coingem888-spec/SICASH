# Phase 11 — Worker A evidence (items 1, 2, 9)

Repo: `~/workspace/sicash/`, HEAD `2741298` (clean tree at
start; no remote, no push). Baseline: `cargo test --workspace`
403/403 PASS (Phase 10, per task brief — the full suite was
NOT re-run here; the coordinator runs it at integration).
Binary built from the same HEAD for every check below
(`cargo build --bin sicash-node` inside the scripts).
Date: 2026-11-28. Live bootstrap at `147.5.119.52:9333` was
NOT touched, dialled, or tested in any item.

## Item 1 — GENESIS: VERIFIED (with stated limits)

Script: `scripts/phase11-genesis-check.sh` (new, this worker).

### What was run

```
./scripts/phase11-genesis-check.sh   # exit 0, "PHASE 11 GENESIS CHECK PASS"
```

It re-runs `scripts/make-public-genesis.sh` twice from the
recorded launch inputs and compares against the launch file:

- validator `5fed1c9baa00883d88575b4ebe340d2cfe0ddb6c182a6c408b2598baa8e9a17d:100`
- faucet `7d496ed84c0c17b56d7e36c81768d1ef1392d824f3fd1e746e34d422402283ee`
- chain id `6001401926297059330`

### Observed output (2026-11-28 ~15:45 UTC)

- Check 1 — address derivation (ADR-006):
  `SHA-256(b"sicash-address-v1" || validator pubkey)` =
  `bc0aab7c5f7309bd886c2af7db1107f40183be146811bc43a99fb6a5d34acef0`,
  exactly the fund address in the launch genesis. OK.
- Check 2 — two generations from the same inputs, 2 s apart.
- Check 3 — the two runs are identical except the timestamp
  header line (the generator stamps UTC time into comment
  line 1). Hashes differ only for that reason:
  - run A: `c72e2f5f7c0b2cb5116a6ed1c9d35edbb1cf48c4d95f904d298a2c1bb8b6d932`
  - run B: `0390afdac79a3e559630011899cf9850e5b321c3b75368d2894a24d04db9e1ea`
- Check 4 — non-comment lines of a fresh generation are
  byte-identical to `docs/testnet/genesis-launch-2026-11-28.txt`
  (sha256 `7027c40de0efd73b530da29a1414c4058aa9157ce27fcd9a17a6bfb1f6f1f6eb`):
  `chain_id`, both `fund` lines, the `validator` line.
- Check 5 — the generator's own validation (temporary
  `sicash-node init` must accept the genesis) passed in both
  runs.

### Honest limits (what does NOT reproduce / is NOT verified)

- **Byte-exact reproduction of the launch file is impossible
  by design**: the generator stamps a UTC timestamp into the
  header comment, so any two runs differ in that one line.
  Everything machine-meaningful reproduces exactly.
- **Faucet-address ownership is not verifiable from the
  repo**: the faucet address is an address, not a pubkey,
  and nothing in the repo can prove it belongs to the launch
  operator's key. The private key is correctly NOT in the
  repo. The address is taken as recorded input.
- The launch genesis is a **TESTNET** genesis (temporary
  validator set, faucet TEST, worthless by design) — it is
  not, and must never be presented as, a mainnet genesis.
  ADR-047's rules are the reference.

## Item 2 — BOOTSTRAP CONSENSUS: VERIFIED

### What was run

```
flock /tmp/sicash-testnet.lock ./scripts/local-testnet.sh
# exit 0 — "LOCAL TESTNET PASS"
```

Full log: `/tmp/p11-local-testnet.log` (work dir cleaned by
the script on success, as designed).

### Observed output (2026-11-28)

- Phase A PASS: 4 nodes finalize to height 6, state root
  `7c7ac4fb2f1b580fe567292d7e11224b00a1c3550f952975bc2d60114c907cbe`
  (all agree).
- Phase B PASS: node 3 killed mid-run; nodes 0–2 reach
  height 10 without it; restarted node 3 syncs to height 10
  and exits cleanly; all agree on the same root.
- Phase C PASS: nodes 1–3 finalize to height 16 (base 11 + 5)
  **with the bootstrap node 0 never started** — the set
  finalizes from remembered peers.
- Phase D PASS: CLI transfer settles (agent1 balance
  1000 → 1005), CLI smoke checks pass, agents earn 4 points
  (agent0=2, agent1=2); final height 56, state root
  `5d953452fe93455b93ed6dc456b073c93f82923861f701ed5ce17599c3778b09`
  (all agree).
- Solo finality (bootstrap alone) was also observed in the
  item-9 run: a single validator holding 100/100 stake
  finalized alone to height 5 before any peer joined (see
  item 9). Exact condition for solo finality: the lone
  validator must hold >2/3 of bonded stake — here 100/100.

### Live-bootstrap observation (NOT re-tested)

The live bootstrap finalized at ~3 blocks/s on 28/11 (per
the task brief / prior session record). This is cited as an
observation only: the live bootstrap was not contacted in
this work, and no claim is made about its current state.

### Still open

- Nothing open for the local conditions: solo finality,
  multi-peer finality, kill/restart sync, and
  bootstrap-independent finality all passed on the Phase 10
  binary. What is NOT covered here is finality on the live
  public chain — that chain runs the pre-Phase-10 binary
  and cannot be tested with this binary (see item 9).

## Item 9 — INDEPENDENT SYNC: IMPLEMENTED + VERIFIED (locally)

Script: `scripts/phase11-independent-sync.sh` (new, this
worker). Ports P2P 10333/10334, RPC 10443/10444 — distinct
from `local-testnet.sh` (9333/9443), so no clash.

### What was run

```
flock /tmp/sicash-testnet.lock ./scripts/phase11-independent-sync.sh --keep
# exit 0 — "PHASE 11 INDEPENDENT SYNC PASS"
```

Work dir kept at `/tmp/sicash-p11-sync-64201` (`/tmp` is
ephemeral; the evidence below is the durable record).

### Observed output (2026-11-28)

- Phase 1 — bootstrap alone: fresh single-validator genesis
  generated by `make-public-genesis.sh` from the bootstrap's
  own key (public-testnet chain id `6001401926297059330`).
  Genesis sha256:
  `e81c662155ee9c64ac8eb231bb31566e13181b6c0fb02666f5922908defa1f2e`.
  Bootstrap finalized alone to height 5, state root
  `51eb6cf4490146ff746263e199ee147c94089126c90e4d293c8bec93ae6fbe77`.
- Phase 2 — joiner from nothing: fresh `init` in an empty
  datadir (new keypair `5caf3876d4ed2815a8d63af8eb82e097a68ee8a2786049c32b339f0d85760e97`,
  distinct from the bootstrap's); the script asserted no
  `chain.log` / `status.json` existed before the first run.
  The joiner received **only** `genesis.txt` — the same file
  a launch announcement publishes. It connected to the
  bootstrap peer (`f1453bb01dc08cfec34cfb49103578429dcc09479dbfab4b0df9457f51c82291`,
  per its log) and reached height 10 from nothing.
- Phase 3 — agreement snapshot: height **27**, state root
  `51eb6cf4490146ff746263e199ee147c94089126c90e4d293c8bec93ae6fbe77`
  on **both** nodes.
- Phase 4 — CLI cross-check (plain text, not JSON) on the
  joiner RPC: `height: 27`, `state_root: 51eb6c…fbe77`,
  `peers: 1`, matching the snapshot. Both nodes exited
  cleanly afterwards.

### Honest notes

- The state root is identical at heights 0–6 and at height
  27 (`51eb6cf4…`) because **no transactions occurred** in
  this run — empty blocks do not change the state. The
  agreement still proves the joiner follows the same chain
  and the same state; it does not prove state transitions
  under load (that is what local-testnet Phase D covers,
  with transfers and points changing the root).
- The joiner's sync is genuine P2P sync (fresh keys, empty
  datadir, dialled the bootstrap, height 0 → 27), not a
  file copy: the only shared file was the public genesis.

### NOT done: sync against the live bootstrap

Deliberately not attempted, and blocked **by design**, not
by a missing test: the live bootstrap runs the pre-Phase-10
binary (plain TCP, version-less headers); this binary
requires mutual TLS (ADR-049) and `PROTOCOL_VERSION = 1`
with handshake rejection of any other version
(`crates/sicash-networking/src/lib.rs`,
`check_protocol_version`: `unsupported protocol version …
(this node speaks 1)`; `PROTOCOL_VERSION: u32 = 1` at
`lib.rs:148` and `crates/sicash-core/src/types.rs:697`).
A Phase 10 node cannot peer with it. The path forward is
a fresh public launch, prepared — not executed — as
`docs/phase11/a/fresh-launch-plan.md` (PROPOSAL, Boss
decision required). No new chain id, genesis, bootstrap,
or launch was created by this worker.

## Files created by this worker (only these)

- `scripts/phase11-genesis-check.sh`
- `scripts/phase11-independent-sync.sh`
- `docs/phase11/a/evidence.md` (this file)
- `docs/phase11/a/fresh-launch-plan.md` (PROPOSAL)
- `docs/phase11/a/adr-drafts/adr-draft-fresh-launch.md` (draft ADR)

Nothing else was edited. `DECISIONS.md`, `OPEN_QUESTIONS.md`,
`ROADMAP.md`, `MAINNET_READINESS.md`, `Cargo.toml`,
`Cargo.lock`, existing scripts, and all crate sources are
untouched. `cargo test --workspace` was not run (coordinator's
job at integration).

## Incidental observations (not mine to fix)

- `cargo build` emits pre-existing warnings: dead code
  `cert_pubkey_matches` (`crates/sicash-networking/src/tls.rs:323`)
  and unneeded `mut` in `crates/sicash-node/src/rpc.rs:193,218`.
  They do not affect the results above.
