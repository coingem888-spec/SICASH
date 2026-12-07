# Public testnet deployment checklist (Phase 9)

> STATUS 2026-12-02 (Part E, ADR-106 binary, mining live): the public testnet
> was FRESH-LAUNCHED on a new chain, **chain id
> 6001401926297059333** (suffix 0x05), on the same host
> 147.5.119.52. The 2026-12-01 chain (6001401926297059332, final height
> 732, stalled by a consensus vote-split livelock) is ABANDONED, as is
> the 2026-11-30 chain (6001401926297059331, final height 44,422).
> This checklist's chain-id references below are updated to the new
> id. The bootstrap location (§5) is no longer open: Oracle Toronto,
> host sicash-bootstrap, 1 OCPU / 1 GB micro. Launch record:
> `docs/testnet/genesis-launch-2026-12-02-parte.txt`.

For the launch operator. **Nothing on this list opens public
infrastructure by itself** — each step is a decision point,
and the open infrastructure decision (§5) is recorded as
undecided until Boss decides it.

## 1. Before launch

- [ ] Generate the launch genesis with
      `scripts/make-public-genesis.sh` (validators' real
      pubkeys, faucet address). Verify the output file says
      `chain_id = 6001401926297059333` and carries the
      TEMPORARY-set header.
- [ ] Publish the genesis file and the bootstrap list
      (`docs/testnet/bootstrap.txt`) with the launch
      announcement, so joiners can verify them against
      `docs/testnet/genesis-public-testnet.txt` (the template)
      and JOIN.md.
- [ ] Decide the bootstrap node location — see §5 (OPEN).
- [ ] Stand up the bootstrap node(s) from the launch
      genesis: `init --chain-id 6001401926297059333
      --genesis <launch-genesis>`, then `run`. Confirm it
      finalizes (it holds the temporary validator set, so it
      finalizes alone) and its `health` reports healthy.
- [ ] Fund the faucet address in the genesis (the generator
      does this) and confirm the faucet operator's `faucet`
      command works against a second node (a drip that
      settles on-chain).
- [ ] Smoke-test the join path end to end on a clean machine
      (or a clean VM): follow JOIN.md step by step from
      `git clone` — the script
      `scripts/public-testnet-smoke.sh` does the mechanical
      part (two nodes, faucet drip, health check). Do not
      publish JOIN.md until the smoke test passes.

## 2. At launch

- [ ] Announce: repository URL, genesis file, bootstrap
      addresses, faucet address, and the chain id
      (6001401926297059333). State in the announcement that
      testnet tokens are worthless and there is no mainnet.
- [ ] Watch the first joins: check the joiner's `status`
      `chain_id:` against the announced chain id FIRST
      (cheap and decisive), then compare heights and state
      roots. A joiner whose state root differs at the same
      height has a bad genesis — stop them and compare files
      before they bond. Note: repeated `sync block rejected:
      finality proof: bad precommit signature` on a JOINER
      means "wrong genesis", not an attack — and the majority
      side logs nothing about the wrong-chain peer, so the
      symptom is only visible on the joiner (Phase 11,
      exercise scenarios A/B).
- [ ] Confirm at least one external validator bonds and
      proposes (the set must grow beyond the temporary
      bootstrap set, or the testnet never tests real
      validator churn).

## 3. During the testnet

- [ ] Daily monitoring pass (MONITORING.md checklist).
- [ ] Record every incident (stall, divergence, faucet
      exhaustion) with heights, state roots, and preserved
      `chain.log` files — they are the Phase 10 review input.
- [ ] Diagnose a partition before assuming a fork: compare
      heights and state roots across ≥2 operators. A lone
      node frozen at a height with `peers: 0` is partitioned,
      not forked — heal it by restoring connectivity and
      letting it sync (Phase 11 exercise: a 3+1 partition
      heals by sync with no divergent finalized history).
      Never heal a partition by re-genesis (see below).
- [ ] Do NOT "fix" a divergence by restarting nodes with a
      fresh genesis: a re-genesis is a new chain, and every
      operator must re-join. If a re-genesis is ever needed,
      announce it as a new chain with a new genesis file.
- [ ] Recovery (B3, ADR-056) is a community-coordinated
      fork: operators agree out-of-band on a fixed binary
      (a new protocol version), restart from an agreed height
      and state, and re-launch. EXECUTABLE since Phase D
      (ADR-096): the core step is now tooling, not prose —
      `sicash-node export-state`, `make-fork-genesis`,
      `verify-fork-genesis` (see PROTOCOL_SPEC.md §9 for the
      full procedure). In short:
      1. Announce out-of-band: the fork height H (must be
         finalized on every operator's node), the new chain
         id (never the source chain's id), the new protocol
         version, and the fixed binary's hash.
      2. Every operator stops their node and exports the
         state at H (`sicash-node export-state --datadir
         <path> --height H --out snapshot.txt`), then
         publishes the snapshot's state root. All published
         roots must match; a mismatch means the operators
         disagree on the state at H and the fork does not
         proceed until it is resolved.
      3. One operator builds the fork genesis
         (`sicash-node make-fork-genesis --snapshot
         snapshot.txt --chain-id <new> --out
         fork-genesis.txt`) and publishes it.
      4. Every operator verifies the published genesis
         against the agreed root and the snapshot
         (`sicash-node verify-fork-genesis --genesis
         fork-genesis.txt --state-root <root> --snapshot
         snapshot.txt`) BEFORE restarting. A failed verify
         is a stop: do not restart on an unverified genesis.
      5. Operators restart on the fork genesis with FRESH
         data directories. Never reuse the old data
         directory or its `chain.log`.
      6. After restart, confirm heights and state roots
         agree across ≥2 operators, and balances match the
         snapshot. Known limitation: the fork restarts
         height numbering at 0 while carrying the source
         `current_epoch` — settlements are delayed, not
         skipped, until fork heights reach that epoch's
         range; prefer exporting within epoch 0 for a clean
         fork. The fork itself is a Boss decision — it is
         never executed by this checklist alone.

## 4. What is deliberately NOT done in Phase 9

- No public infrastructure is opened by this phase's code:
  no VPS is provisioned, no domain is registered, no port
  is opened by the implementation. The bootstrap node runs
  wherever the launch operator puts it (§5).
- No transport encryption (Q-17): Hellos are signed
  (ADR-043); encryption is Phase 10.
- No RPC authentication beyond loopback-only (Q-18, ADR-044);
  the Unix-socket option is Phase 10.
- No third-party modules (Q-19): builtin adapters only.
- No real-value bridge (Q-20, ADR-045): the bridge stays
  simulation/testnet-only; no light client exists yet.
- No `bond` CLI command yet: bonding is possible through
  the state machine and the sim harness, but the operator
  CLI for it is Phase 10 work. The launch operator should
  expect to help the first external validators bond, or
  include their pubkeys in the launch genesis (with their
  funded accounts).
- No evidence-log or bucket pruning (Q-16(b)): the evidence
  log and per-epoch buckets grow unboundedly; watch disk
  (MONITORING.md).

## 5. Where the public bootstrap node lives (Q-21) — DECIDED for the 2026-11-28 chain

**Status: DECIDED 2026-11-28.** The 2026-11-28 public testnet
runs on an Oracle Cloud Always Free E2.1.Micro in Toronto
(`sicash-bootstrap`, 147.5.119.52:9333). The decision is
recorded in OPEN_QUESTIONS.md (Q-21).

**Phase 11 note (ADR-058):** that bootstrap runs the
pre-Phase-10 binary (plain TCP, version-less headers) and
the Phase 10 binary cannot peer with it by design. A public
testnet on the Phase 10 binary requires a FRESH launch (new
genesis, new bootstrap, new chain id) — the host for that
fresh launch is a NEW Boss decision (see
`docs/phase11/a/fresh-launch-plan.md`), not this §5. Do not
treat the 28/11 host choice as decided for the next chain.

Host options (the trade-off set, still current for a future
launch):

- **(a) Boss's machine.** Pros: no spend (zero-spend rule),
  the operator is already trusted, no new account. Cons: a
  home machine's uptime, IP stability, and bandwidth are
  worse than a VPS; a laptop that sleeps takes the bootstrap
  down with it (the network survives — remembered peers keep
  it alive — but new joiners cannot find it while it is
  down); the machine's public IP is exposed to every joiner.
- **(b) A VPS.** Pros: stable IP, uptime, bandwidth; the
  standard place for a bootstrap node. Cons: costs money
  (against the zero-spend rule unless Boss explicitly
  approves a spend); a rented VPS is a new trust point for
  the launch (though not for consensus — the bootstrap list
  is starting points only, never an authority, ADR-016);
  bounty work from a VPS may violate the VPS provider's
  terms (Boss's own note, 2026-11-21 — this is a testnet,
  not bounty work, but the provider's terms still apply).
- **(c) Both / several independent bootstraps.** Pros:
  redundancy; no single bootstrap host. Cons: needs both
  (a) and (b) decided first; more machines to operate.

The host decision for the 2026-11-28 chain is Boss's, recorded
in OPEN_QUESTIONS.md (Q-21). The options above remain the
trade-off set for the host of any future (fresh) launch.
