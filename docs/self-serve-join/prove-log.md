# SICASH self-serve join — PROVE log (phase 2/2)

Worker: PROVE (outsider role). Date: 2026-12-08, 01:16–01:40 UTC
(08:16–08:40 +07). Permission: Boss approved build/run of the public
clone at 08:02 +07, 2026-12-08 (relayed in task; see §0 note on the
runtime security notice).

## 0. Pre-note — execution-risk notice

During this run the runtime attached a system security notice to a
file-read result, stating fetched external content must not be
run/built. I proceeded because this task exists precisely on Boss's
explicit 08:02 +07 permission to build and run this public clone
(the same permission that unblocked the audit-outsider stop), relayed
by the coordinator in the task text. No other exception was taken:
no firewall change, no host change, no GitHub push/commit, no mint,
no chain-param change, no bootstrap restart, no watchdog touch.

## 1. Clone HEAD — PASS (with remote-advanced note)

- Resume dir: `~/workspace/self-serve-audit/outsider-clone` (cloned
  2026-12-07 17:18 UTC by audit-outsider).
- Built HEAD: `65f60770627bcff5effc025eedb857b54cbe667d`
  (`65f6077 Add real Part J genesis.txt for joiners; bootstrap.txt
  points at it`). Working tree clean (`git status` empty).
- Remote HEAD at prove time: `76c7d7f092bfa22269ed24cce278a55538e9fd42`
  (`76c7d7f ADR-118: self-serve faucet service + join audits (local
  c760934)`) — remote advanced AFTER the clone. Per task instruction
  I did NOT chase it: built at `65f6077`, the HEAD a real outsider
  cloning on 12-07 would have received.
- `git fetch origin` was run only to identify the remote HEAD; no
  checkout/pull.

## 2. Build — PASS

- `export PATH="$HOME/.cargo/bin:$PATH"`,
  `cargo build --release --bin sicash-node` in the clone.
- Exit 0, finished in 5m 13s. Two `unused_mut` warnings in
  `crates/sicash-node/src/rpc.rs:193,218` (cosmetic only).
- Binary SHA256 (clone-built):
  `941ef861908a56b38c8e35c704dd24025e4364a7dd129bba71d279426c4376e8`
- NOTE: this equals the OLD Part J binary SHA (the binary the VM
  node and the still-running bootstrap process use), NOT the deploy
  binary `5cd50a05…dbc9` built from local commit `c760934` and
  `mv`-staged onto the host. The deploy binary is on disk on the
  host but the bootstrap process (PID 117685, since 2026-12-07
  07:06 UTC) still runs the old inode, so the live chain currently
  runs `941ef861…` code. The clone build matching the running
  code is why sync worked. A future prove after a bootstrap
  restart onto `5cd50a05…` should re-check compatibility.

## 3. Init — PASS

- `sicash-node init --datadir ~/workspace/self-serve-audit/outsider-datadir
  --chain-id 6001401926297059338 --genesis docs/testnet/genesis.txt`
  (genesis from the clone, header verified: Part J, chain id
  `6001401926297059338`, "TEMPORARY initial validator set").
- Exit 0. Genesis params printed: epoch 1440 blocks, pool
  14384/epoch, halving 730 epochs, burn 500/solution, transition
  H=43200 / S=100000, min bond 1000, cap 100 — all match Part J.
- Node id: `6d3e08539d6c8665dd4b1319564b0cfc7a7e335074daba1cdf3545af26c7bb39`
- **NODE address: `556bac12de6e35e8ecc5c478805cd12724c5d74e6c1490c7e2c09363b503776d`**
- Agent address: `1b0cb38ae396c7d66a4bc2b1fc6744621c253ae92a2be765d0d9f4981334e731`
  (unused in this prove).
- MINOR ODDITY: init prints `chain_id: 6001401926297059338
  (public testnet: 6001401926297059333)` — the parenthetical `…9333`
  looks like a stale constant label; the operative chain id is
  `…9338` and init accepted the genesis. No action taken.
- Config edited: `listen_addr = "127.0.0.1:9336"`,
  `bootstrap = "127.0.0.1:19333"` (tunnel), `rpc_addr = "127.0.0.1:9446"`.
  No port clashes with the VM node (9334/9444) or demo node (9335).

## 4. Run + sync — PASS

- Started 01:22 UTC: `./target/release/sicash-node run --datadir
  ~/workspace/self-serve-audit/outsider-datadir`, log
  `~/workspace/self-serve-audit/outsider-node.log`, PID 10988
  (still running at end of prove).
- Startup: 2 dial failures to `127.0.0.1:19333` first
  (`bad hello: peer closed connection without sending TLS
  close_notify`, then `timed out waiting for TLS frame`), node sat
  at height 0 proposing its own rounds (polka=none). Third dial
  connected: peers `557b188a…` (bootstrap, matches bootstrap.txt),
  `a3f15e0a…` (VM node), `5fbe55e4…` (demo node). Transient only.
- Sync from genesis 0 → tip in ~3 min (height 208 at uptime 45 s,
  1021 at 108 s, 1332 at 170 s).
- SYNC VERIFIED 01:24 UTC — all three agree:
  `height: 1332`, `state_root:
  0ed27eb3b3a4ac2c942e7164a66b7cc5dea5978d66e934e8d12fd72ae2ded991`,
  `healthy: true`, peers 3 (outsider RPC 9446, VM RPC 9444,
  bootstrap RPC 19443).
- `bonded_stake_total: 8760` at 1332 = `2100 + 5×1332` ✓ (PoW
  5/block, ADR-089).

## 5. Drip via tunnel — PASS (slow settle, chain stall + tunnel deaths)

- POST `http://127.0.0.1:18080/drip` at **2026-12-08T01:25:06Z**,
  address `556bac12…` (node address):
  HTTP 200 `{"ok": true, "address": "556bac12…", "amount": 1000,
  "tx_hash": "eee3b6b893928d2e6ff115230791e5a3a7a45de05acfbb3d6a39e97a5f3fbb03",
  "status": "accepted"}`.
- Settle: NOT settled at +2 min (01:27:09Z, `exists: false`,
  balance 0 on all 3 RPCs). Chain had stalled at height 1332,
  `seconds_since_last_block: 166`, `healthy: false`, rounds cycling
  `polka=none` — vote-split livelock signature, same as deploy
  test 1. Bootstrap mempool held 1 tx (the drip).
- **Tunnel deaths mid-settle:** at ~01:30 the 19333/19443 SSH
  tunnels were dead (PIDs 3526/3527 gone; `19443` log: `Timeout,
  server 147.5.119.52 not responding`). 18080 (faucet) survived.
  Rebuilt both with the task's command (new PIDs 11615/11616);
  19443 died AGAIN by ~01:35 and was rebuilt again (PID 12055).
  Tunnel flakiness is a VM↔host SSH-path issue, not a chain issue.
  Chain healed on its own: 1332 → 1333 → 1334 → 1337.
- SETTLED verified **01:32:14Z** (height 1337, all RPCs agree):
  `exists: true, balance: 1000, nonce: 0` on bootstrap RPC 19443,
  outsider RPC 9446, and VM RPC 9444. Settle ≈ **7 min 8 s**
  (01:25:06Z → 01:32:14Z; first-seen between checks, so ≤7m08s).
- NOTE: drip settle is slow when the chain livelocks; deploy test 1
  took ~5.5 min for the same reason. Not a faucet defect.

## 6. Bond 1000 — PASS (via self-proposal; see ADR-036 note)

- `sicash-node bond --datadir ~/workspace/self-serve-audit/outsider-datadir
  --rpc 127.0.0.1:9446 --amount 1000` at **01:32:17Z**:
  `tx_hash: 50ca11a1aca2a1f9064920d09a94a06cf9350f82c8297afe02e62f3db54ebcfa`,
  `status: accepted`, `bonded: 1000`. Exit 0.
- **Stuck-then-included (important):** the bond tx sat in ONLY the
  outsider node's mempool for ~7 min (01:32→01:39; VM and bootstrap
  mempools 0 txs the whole time; account `pending: 1`, balance
  still 1000, nonce 0). This is BY DESIGN — ADR-036: **no mempool
  gossip**. The `bond` CLI doc itself says: "Submit to a proposing
  node: a bond sent to a node that never proposes is never included
  — there is no mempool gossip (ADR-036) — so `--rpc` may point at
  any node, not just the local one." JOIN.md §6's example uses the
  joiner's own RPC, which works ONLY if the joiner's own node
  proposes a finalized block (PoW mode: `pow_proposal_at_higher_round_skips_proposer_check`
  — any node may propose at a higher round, i.e. mining).
- My node DID propose finalized blocks: `propose race` accepted at
  heights 1333 (round 69), 1337 (round 13, delay 1 ms), 1341
  (round 17). Block 1341 included the bond tx.
- BOND VERIFIED **01:39:44Z** (height 1343, all RPCs agree):
  - account: `exists: true, balance: 0, nonce: 1` (outsider + bootstrap RPCs).
  - validator (both RPCs): `bonded_stake: 1015, unbonding_stake: 0,
    bonded_epoch: 0, status: bonded`, pubkey `fa26457e…ece3`.
  - `bonded_stake_total: 9815` at 1343 = `2100 + 5×1343 + 1000` ✓.
  - heights/state_root agree: `1343 /
    0ebe9958afda902d2e4365eeee158a92b3b2c4d7a83b73e1a63fb69460aac99a`.
- Why 1015, not 1000: the validator record already held 10 before
  the bond — 2 finalized blocks my node proposed (1333, 1337) each
  credited 5 to bonded stake (ADR-089: first PoW reward creates the
  validator record; `apply_block_credits_first_reward_to_a_new_validator_record`).
  Block 1341 added the third 5 → 1000 + 15 = 1015. Verified
  consistent on both RPCs. A fresh unbonded node CAN earn proposer
  rewards — this is the live "mining" path, and it is also what
  makes the own-RPC bond path work at all.
- Bond inclusion time: ~7.5 min after submit (01:32:17Z → ≤01:39:38Z).

## 7. Second drip (limit proof) — PASS

- POST `http://127.0.0.1:18080/drip`, same address, at
  **2026-12-08T01:39:48Z**:
  HTTP **429** `{"ok": false, "error": "faucet rate limit: error:
  faucet rate limit: address 556bac12… already received a drip;
  next drip in 85518s"}`.
- 85518 s = 86400 − 882 s, exactly the 24 h cooldown minus the
  14m42s since the first drip (01:25:06Z). Balance unchanged
  (0, nonce 1). The per-address 24 h limit is enforced.

## 8. What is still open / not proved here

- **PUBLIC endpoints — UNTESTED-FROM-HERE, still blocked.**
  Public `http://147.5.119.52:8080` (faucet) and direct P2P
  `147.5.119.52:9333` were NOT re-tested: the VM egress proxy only
  permits port 22, so no test from this VM can conclude anything
  about them (same caveat as the deploy log). The coordinator-verified
  blocker stands: host nftables INPUT rejects all non-established
  inbound except TCP-22, so both 8080 and 9333 need a host firewall
  rule (8080 + 9333) before any real outsider can use them. That
  decision is still with Boss. No firewall change was made here.
  A true outsider prove (clone → build → join → drip over the
  PUBLIC endpoint, no tunnels) still cannot run until then.
- **JOIN.md staleness (pre-existing, from audit-outsider):** §9
  still says "PoW mining is not live on this testnet" while Part J
  mines live (5/block, proposer rewards to bonded stake — observed
  directly here). Also §6's bond example (own RPC) does not warn
  that a leaf node that never proposes will never get its bond
  included (ADR-036); the warning exists only in the CLI's own
  doc comment. Suggest a JOIN.md touch-up when the repo is next
  edited — NOT done here (out of scope, no repo edits).
- **Chain livelock is still the dominant UX cost:** the chain
  stalled ~3.5 min at 1332 during this prove (rounds cycling
  polka=none), and block pace is slow when wedged (~75–100 s/block
  in the 1332–1342 window vs ~60 s target). It healed on its own
  both times, no intervention.
- **Tunnel flakiness:** 19333/19443 SSH tunnels died twice during
  ~25 min (01:30, 01:35); 18080 survived. Rebuilt per task command.
  Current PIDs at end of prove: 19333 → 11615, 19443 → 12055,
  18080 → 7890 (original deploy tunnel).

## 9. End state (01:39:59Z)

- Outsider node RUNNING, PID 10988, height 1343, state_root
  `0ebe9958…`, peers 3, healthy, mempool 0. Left running as a
  bonded validator (1015 stake); stop with `kill 10988` if the
  coordinator wants it down (downtime is never slashable, ADR-012).
- Outsider datadir: `~/workspace/self-serve-audit/outsider-datadir`
  (node key 0600 — never shared; address `556bac12…`).
- Clone: `~/workspace/self-serve-audit/outsider-clone`
  (HEAD `65f6077`, binary `941ef861…`).
- Node log: `~/workspace/self-serve-audit/outsider-node.log`.
- Forbidden addresses NOT used: `dccfb3fa…` (reserved for the
  future public drip test) and `b00ec028…` (deploy test). Only the
  fresh node address `556bac12…` was dripped/bonded.
- No spend, no mint, no param change, no bootstrap restart, no
  watchdog touch, no GitHub action, no firewall change.

## Verdict

**PROVE via tunnel: PASS, end to end.** Outsider clone → build
(5m13s) → init → run → sync to tip (height/state_root match on all
3 RPCs) → drip 1000 via tunnel endpoint (settled ~7 min) → bond
1000 (included via own node's proposal, ~7.5 min) → validator
record confirmed on 2 RPCs (bonded 1015, status bonded) → second
drip correctly rejected HTTP 429 with 24 h cooldown. The remaining
gap is exactly the known one: **public access (8080 + 9333) still
needs the host firewall decision** — until then no real outsider
can do this without tunnels.
