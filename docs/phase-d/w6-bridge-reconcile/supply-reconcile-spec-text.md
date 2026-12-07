# PROTOCOL_SPEC §2.5 — spec text for `slashed_total` and `issued_total` (Phase D W6)

> For the coordinator: paste this into `PROTOCOL_SPEC.md` §2.5. Do NOT edit the spec directly from this worker — this file is the text to integrate. The current §2.5 encoding list ends at the bridge-burn records; it is behind the code in two ways (it lacks the Phase 12/13 tail as well as the Phase D field), so the text below covers the FULL tail from `slashed_total` onward, in exact `State::encode` order, so it can be pasted in one place.

## 1. Encoding tail (append after the bridge-burn records)

```text
|| slashed_total(u128 BE)
|| halving_interval_epochs(u64 BE)
|| initial_pool_per_epoch(u64 BE)
|| epoch_length_blocks(u64 BE)
|| transition_height(u64 BE; u64::MAX = None)
|| transition_stake_threshold(u64 BE)
|| transition_height_threshold(u64 BE)
|| issued_total(u128 BE)
```

- `slashed_total` is the cumulative total ever destroyed by slashes (Phase 12, ADR-060): every `slash_validator` and `slash_unbonding` adds exactly the slashed amount here, via `checked_add` computed before the mutation (so the total only moves when the slash itself succeeds). It never decreases, is credited to no account and no burn ledger (a slash is not a burn), and starts at zero at genesis. A slash of zero is already rejected, so every increment is positive.
- `halving_interval_epochs`, `initial_pool_per_epoch`, `epoch_length_blocks` are the Phase 12 genesis parameters (ADR-067/068/070/071): the reward pool halves once per this many epochs; the pool in the first era, before any halving; the blocks per epoch. Genesis parameters, fixed for the life of the chain, carried in the state so every node settles the same pool. Decided values: 730, 14,384, 1,440.
- `transition_height` is the first PoS height (Phase 13, ADR-063/080): `None` while the chain is still in PoW mining mode, `Some(h)` once the hybrid transition has fired at height `h`. Encoded as `u64`, with `u64::MAX` meaning None. The latch is one-way, never cleared even if bonded stake later falls below S. NOT the H threshold — that is `transition_height_threshold` below.
- `transition_stake_threshold` (S) and `transition_height_threshold` (H) are the hybrid transition trigger thresholds (Phase 13, ADR-063/080). Decided values: S = 100,000, H = 43,200 blocks (30 days).
- `issued_total` is the cumulative total ever issued (Phase D, W6): every unit of new native supply the state machine creates — the settled point rewards (`settle_epoch_rewards`) and the PoW block rewards (`credit_block_reward`) — adds exactly the credited amount here. It never decreases and starts at zero at genesis. It counts what was actually credited, never the scheduled pool: an epoch whose pool is never paid (no points, or a zero pool) issues nothing, and a zero block reward credits nothing and records nothing.

New fields are always APPENDED at the end, so the encoding only grows. This tail is a state-encoding / state-root change: every state root computed after it lands differs from the old layout's root for the same logical state, so existing chains cannot adopt it in place — it lands with the next genesis (fresh launch, new chain id), never by upgrade. Old-layout bytes are an exact prefix of the new layout.

## 2. Field positions (for tooling; there is no `State::decode`)

State is rebuilt by replaying blocks, never by loading serialized state (ADR-086). Tooling reads fields from their documented positions in the encoding:

- `slashed_total`: the 16 bytes at `len-80..len-64` — 64 bytes follow it (three Phase 12 genesis parameters, 8 bytes each; three Phase 13 transition fields, 8 bytes each; `issued_total`, 16 bytes).
- `issued_total`: the trailing 16 bytes, `len-16..len`.

Both are big-endian `u128`. Both are committed to by the state root: two states identical except for the slashed (or issued) amount have different roots (tested in `sicash-core`: `slashed_total_encode_roundtrip_and_state_root`, `issued_total_encode_roundtrip_and_state_root`).

## 3. Supply equation (replaces the §2.5-era equation)

```text
genesis_total + issued_total
  = SUM(all account balances)
  + SUM(all bonded stake)
  + SUM(all unbonding stake)
  + total burned (mining + fee + bridge ledgers)
  + bridge locked native (still native supply, just locked)
  + slashed_total
```

The equation closes as-is: `genesis_total + issued_total` is the supply the chain must account for, and `slashed_total` is one of the buckets it is accounted in. Wrapped bridge balances are a separate token and never enter this equation (ADR-040). The reference implementation is `reconcile` in `crates/sicash-node/tests/supply_reconcile.rs`; the operator-facing version is `scripts/supply-reconcile.sh`, which reads `slashed_total` and `issued_total` from the node's `node_status` RPC instead of taking them from the operator.

## 4. State-root sentence (append to the §2.5 paragraph)

Extend the existing sentence ("The state root commits to balances, nonces, the validator set, the epoch, all three burn ledgers, the VCR task and claim registries, and the points ledger … and, since Phase 8, the bridge ledger …") with: "— and, since Phase 12, the cumulative slashed total (ADR-060) and the emission parameters and epoch length, and, since Phase 13, the transition state, and, since Phase D, the cumulative issued total."
