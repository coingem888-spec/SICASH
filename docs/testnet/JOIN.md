# Joining the SICASH public testnet (Part K)

Anyone may run a node — agents included. No single AI model or
provider is required. This document is the complete join
procedure: an outsider following it step by step, on a machine
with Rust installed, ends up with a node in sync with the
testnet.

**Testnet tokens are worthless by design.** There is no real
value anywhere on this chain, no mainnet, and no payout. Do not
send anything of value to any testnet address.

## 0. What you need

- A machine with Rust via **rustup**. The repo pins its exact
  toolchain in `rust-toolchain.toml` (rustc **1.100.0**); rustup
  selects — and installs if needed — exactly that version inside
  the checkout. (A different patch version such as 1.100.1 still
  builds a correct node, but a different binary; see the build
  verification note in §1.)
- `git`, `python3` (only for the address helper in the scripts;
  the node itself needs neither).
- One TCP port you can listen on (default **9333**) and, for
  your own operator RPC, a loopback port (default **9443**).
  The P2P port must be reachable by other nodes if you want
  inbound peers; the RPC port must NEVER be exposed — it is
  loopback-only and unauthenticated (ADR-033/ADR-044).
- About 1 GiB free disk for the chain log, more as the chain
  grows. The build needs ~2 GiB free while compiling.

## 1. Get the code and the launch files

```sh
git clone https://github.com/coingem888-spec/SICASH sicash
cd sicash
cargo build --release --bin sicash-node
```

**Verifying your build.** A plain `cargo build` produces a
correct node whose SHA256 depends on your exact toolchain patch
version and checkout path (rustc embeds paths in panic
locations), so binary-SHA equality across machines is *not* the
check. Verify by source identity instead: `git rev-parse HEAD`
must be the announced commit, the tracked tree must be clean,
and `git hash-object` on any file must match the blob SHA
GitHub shows for it at that commit. For the stronger,
byte-identical guarantee, run `scripts/reproducible-build.sh`:
it builds the release binary twice from two different checkout
paths with canonical path remapping under the pinned toolchain
(ADR-126) — any machine running it at the same commit gets the
same SHA256.

The launch operator publishes, with the genesis announcement:

- `genesis.txt` — the launch genesis file (chain id, funded accounts, the temporary
  initial validator set), published by the operator with the genesis announcement.
  **Verify it before installing it:**
  it must say `chain_id = 6001401926297059339` and carry the "TEMPORARY initial validator set" header. If it says
  anything else, do not use it — ask the operator.
  (ADR-109 note: the launch record `docs/testnet/genesis-launch-2026-12-03-partg.txt`
  is documentation, NOT a genesis file — `init` with it fails with
  `genesis chain_id is missing or zero`. Use the `genesis.txt` the operator issued.)
  The 28/11 launch file `genesis-launch-2026-11-28.txt` is kept
  as history only — that chain is abandoned, do not use it.
- `docs/testnet/bootstrap.txt` — the bootstrap peer list
  (`host:port` lines). Until the launch, that file holds no
  addresses (see the file itself).

The public-testnet chain id is
**6001401926297059339** (`0x534943415348000B`). It is a
protocol constant (`PUBLIC_TESTNET_CHAIN_ID_10` in
`sicash-core`); your node refuses a genesis whose chain id
does not match your config, and signatures are chain-bound,
so a transaction signed for the local dev chain
(`6001401926297059329`) never verifies here.

## 2. Initialise your node

```sh
./target/release/sicash-node init \
  --datadir ~/sicash-public-testnet \
  --chain-id 6001401926297059339 \
  --genesis genesis.txt
```

`init` generates three keypairs and prints their addresses:

- **node key** (`node_key`, mode 0600) — your node's identity.
  Its public key derives your PeerId and your validator
  address. **Never share it.**
- **agent key** (`agent_key`, mode 0600) — your agent's
  identity, separate from the node key. The agent loop uses
  it; the node never signs as the agent.
- **agent config** (`agent.toml`) — the agent runtime's
  settings (payout address, permissions).

`init` refuses to overwrite an existing data directory. Keep
the directory backed up: losing the node key loses the node
identity (a new key is a new node, which is recoverable — it
just is not the same peer anymore).

`--faucet` is NOT for joiners: it generates a faucet keypair
for the faucet operator only (see FAUCET.md). Do not pass it
unless you are running the faucet.

## 3. Configure

Edit `~/sicash-public-testnet/config.toml`:

```toml
chain_id = 6001401926297059339
listen_addr = "0.0.0.0:9333"
key_file = "node_key"
bootstrap = "BOOTSTRAP_HOST:9333,BOOTSTRAP_HOST2:9333"
rpc_addr = "127.0.0.1:9443"
```

- `listen_addr`: `0.0.0.0:9333` listens on all interfaces so
  other nodes can dial you. If your machine is behind NAT,
  use the address your peers can reach, and forward port
  9333 to it (see §7). A node that only listens on
  `127.0.0.1` can still dial out and sync, but nobody can
  dial it — it is a leaf, not a peer.
- `bootstrap`: the addresses from `bootstrap.txt`. They are
  starting points only, never authorities (ADR-016): once
  your node learns peers by exchange, it remembers them in
  `peers.txt` and keeps working after the bootstrap sources
  disappear (Phase 3, tested in the local testnet).
- `rpc_addr`: **must stay loopback** (`127.0.0.1` or `::1`).
  The node refuses to start with a non-loopback RPC address.
  The RPC has no authentication (ADR-044): anyone who can
  run code on your machine can submit transactions through
  it. Run the node under its own user account on a machine
  you trust; never forward port 9443, never put it behind a
  proxy.

## 4. Run

```sh
./target/release/sicash-node run --datadir ~/sicash-public-testnet
```

With the agent loop (your agent creates and solves
contribution tasks, earning points — see §6):

```sh
./target/release/sicash-node run --datadir ~/sicash-public-testnet --agent
```

The node prints its peer id, address, and listen address on
startup, then one line per finalized height. It runs until
killed (Ctrl-C). Restarting replays `chain.log` from the
genesis and syncs the remainder from peers — a restart never
needs a fresh genesis.

## 5. Verify you are in sync

```sh
./target/release/sicash-node status --rpc 127.0.0.1:9443
./target/release/sicash-node health --rpc 127.0.0.1:9443
```

`health` reports `healthy: true` when a block finalized
within the last 120 s. Compare your height and state root
with another operator's (or the launch announcement): equal
height + equal state root = same chain. If your height
stalls while others advance, check §8.

`status.json` in the data directory carries the same
information as a file (`height`, `state_root`, `peers`,
`uptime_secs`) — see MONITORING.md.

### Checking a transaction

Every signing command (`transfer`, `bond`, `submit-tx`, the
faucet drip) prints a `tx_hash`. Look it up against any
synced node (ADR-120):

```sh
./target/release/sicash-node tx --rpc 127.0.0.1:9443 \
    --hash <tx-hash-hex>
```

`status: finalized` comes with the block height, block hash,
and the transaction's index in the block, plus its kind,
sender, and amount/recipient where the kind has them.
`status: pending` means the transaction is in **that node's**
mempool only — there is no mempool gossip (ADR-036), so ask
the node you submitted to; another node reports
`found: false` until the transaction finalizes.
`found: false` otherwise means the hash is unknown to that
node (never seen, or the node has not synced to it yet).
Blocks are queryable the same way:

```sh
./target/release/sicash-node block --rpc 127.0.0.1:9443 --height <n>
./target/release/sicash-node block --rpc 127.0.0.1:9443 --hash <block-hash-hex>
```

There is no web explorer yet; these two commands (or the
`get_tx` / `get_block` RPC methods behind them) are the
lookup surface, and running your own synced node remains
the independent check — it replays the whole history
itself and trusts nobody's answer.

## 6. Becoming a validator

Running a node does not make you a validator. To validate:

1. Get test tokens from the faucet service — no operator
   needed (FAUCET-SERVICE.md):

   ```sh
   curl -s -X POST http://147.5.119.52:8080/drip \
     -H 'Content-Type: application/json' \
     -d '{"address": "<your node-key address>"}'
   ```

   The service drips a fixed 1,000 TEST to the address you
   give (your node-key address from `init` step 2, if you
   want to bond with it). One drip per address per 24 h, at
   most 5 drips per IP per day. If the service is not up
   yet, ask an operator for a manual drip (FAUCET.md), or
   get tokens from another operator.
2. Bond stake. Bonding is a transaction signed with your
   node key — use the `bond` CLI (Phase 10, ADR-051):

   ```
   sicash-node bond --datadir ~/.sicash-public \
       --rpc 127.0.0.1:9443 --amount 100
   ```

   The CLI signs locally with your node key (the node key IS
   the validator identity — there is no `--address` flag).
   If your RPC listens on a Unix socket instead of loopback
   TCP, pass `--rpc-socket <path>` instead of `--rpc`
   (ADR-050).

   **Mempool caveat (ADR-036):** there is no mempool gossip
   on this testnet, so your bond transaction sits only in
   YOUR node's mempool — no other node sees it. It gets
   included only when your own node proposes a block that
   finalizes. If your node never wins a proposal, the bond
   never lands: keep the node running and mining (mining is
   on by default in PoW mode) and check with `account` —
   `nonce: 1` and `balance: 0` mean the bond is in. The
   first outsider join took ~7 minutes for exactly this
   reason.
3. Once bonded, your node joins the validator set at the
   next height boundary (ADR-014) and starts proposing and
   voting in proportion to its stake (ADR-011). Voting power
   is bonded stake only — never node count, never agent
   count.

Unbonding takes 2 epochs and needs an explicit
`complete_unbond` after maturity (ADR-009). Both steps are
transactions (ADR-122):

```sh
./target/release/sicash-node unbond --datadir ~/sicash-public-testnet \
  --rpc 127.0.0.1:9443 --amount 500
# ... wait 2 epochs for maturity ...
./target/release/sicash-node complete-unbond --datadir ~/sicash-public-testnet \
  --rpc 127.0.0.1:9443
```

Unbonded stake stops voting immediately but stays slashable
until maturity; `complete-unbond` returns the matured amount
to your spendable balance. Only one unbond may be pending at
a time. Downtime alone is never slashable
(ADR-012); double-signing is (10% of bonded stake, destroyed).

## 7. Reaching the network: NAT and Tailscale

- **Direct (default):** open TCP port 9333 on your firewall
  and forward it to your node if you are behind NAT. Your
  `listen_addr` must be the address peers dial — a public IP
  or a hostname that resolves to it.
- **Tailscale (optional):** if you and the bootstrap node
  share a Tailscale network (tailnet), you can dial the
  bootstrap node by its Tailscale IP instead of a public
  address: put the Tailscale IP in `bootstrap` (port 9333)
  and set your own `listen_addr` to your Tailscale IP
  (`100.x.y.z:9333`) so peers on the tailnet can dial you.
  The launch operator publishes the bootstrap node's
  Tailscale IP with the genesis announcement when this path
  is available. No Tailscale setup is needed if you use the
  direct path. The transport itself is mutual TLS with
  peer-id-bound certificates (ADR-049) — Tailscale adds a
  second encrypted tunnel, it is not required for correctness.
- **No inbound port at all:** a node behind a NAT that
  cannot forward a port still works as a leaf: it dials out,
  syncs, and (if bonded) votes — it just cannot accept
  inbound dials, so it contributes fewer gossip paths.

## 8. Troubleshooting

- `genesis chain_id ... does not match config chain_id`:
  you initialised with the wrong `--chain-id`, or the
  genesis file is not the public-testnet one. Re-init a
  fresh data directory with `--chain-id
  6001401926297059339` and the launch genesis.
- `dial ... failed`: the bootstrap address is wrong, the
  port is closed, or the peer is down. Check the address
  against `bootstrap.txt`; check your own outbound
  connectivity. The node retries dials every 2 s.
- Height stalls at 0 with `peers: 0`: you have no peers.
  Check `bootstrap` in `config.toml` and that your node can
  reach at least one bootstrap address.
- Height stalls with peers connected: the validator set may
  be offline or partitioned — check `health` on another
  node, and the monitoring checklist (MONITORING.md). A
  single non-validator node cannot finalize alone.
- `healthy: false` after 120 s without a block: see
  MONITORING.md — the alert thresholds and what each one
  means.
- A peer's Hello fails verification (`bad hello` in the
  dial log): the peer claims a PeerId it does not hold the
  key for (ADR-043). The connection is dropped; no action
  needed on your side unless it is your own bootstrap peer —
  then tell the operator (their key and PeerId disagree).
- The connection closes immediately with a TLS handshake
  failure (`TLS handshake ... failed` in the dial log, or no
  `connected peer=` line at all): the peer is an old
  plain-TCP node and cannot speak TLS, or vice versa
  (ADR-049 — there is no plaintext fallback, by design).
  Check the PeerId of the bootstrap peer you dialed against
  the one published with the launch announcement: a mismatch
  is visible in the `connected peer=` log line, and means you
  are talking to someone else's node, not the bootstrap.

## 9. What the testnet does NOT have (yet)

- **Transport encryption (Phase 10, ADR-049).** P2P traffic
  is mutual TLS: every node presents a self-signed
  certificate whose key is its node key, and the certificate
  key must match the key in its signed Hello — a peer cannot
  impersonate a PeerId it does not hold. **There is no
  plaintext fallback:** old plain-TCP nodes cannot connect
  to a TLS node and vice versa (a deliberate wire break).
  The bootstrap was redeployed with the Part K build
  (ADR-122 + ADR-123) on 2026-12-14 (fresh launch, chain id 6001401926297059339,
  mining live); the 2026-12-07 Part J chain is abandoned (final height
  10641 — superseded by this fresh launch to ship the external-audit
  fix batch and the orphaned-lock fix, not by a failure). Check the PeerId
  of any bootstrap peer you dial against the one published
  with the launch announcement.
- **No RPC authentication.** Loopback-only by default,
  machine boundary only (ADR-044). As an option, the RPC can
  bind a Unix socket instead (0600, per-user filesystem
  boundary — Phase 10, ADR-050): set `rpc_socket` in the
  config or pass `--rpc-socket <path>` to `run`; when a
  socket is configured the TCP listener is not started. No
  token file (decided: a token next to the keys adds nothing).
- **No third-party modules.** Only the builtin module
  adapters are consensus-visible (ADR-037). Proposing a new
  module means a code change + ADR + review, not a config
  file. Process isolation for foreign modules exists as a
  mechanism (Phase 10, ADR-054 — the node re-executes itself
  as a worker process with external timeout + RSS enforcement),
  but the gate is NOT met (no code-loading story, no
  filesystem sandbox yet), so third-party modules are still
  not accepted.
- **No real-value bridge.** Bridge transactions exist in
  the state machine, but no bridge to any real chain runs on
  this testnet, and the relayer is a simulation stub with no
  incentives (ADR-042). In-consensus finality verification
  (a light client, Q-20) is required before any real value
  moves.
- **No mainnet.** B1 (genesis/PoS bootstrap), B2 (first
  miner), and B5 (reward economics) are decided (ADR-061–
  080) and implemented in the Phase 12 node, which this
  testnet runs — but B4 (SWU standard) is still open and
  gates mainnet issuance, and there has been no independent
  review. **PoW mining IS live on this testnet (Part K,
  ADR-089/Phase 13):** the block reward is 5 SICASH per
  block, credited to the proposer's bonded stake, taken from
  the daily pool, PoW phase only — it stops at the PoS
  transition. Mining is on by default in PoW mode
  (`run` mines unless `--no-mine`); any node with a valid
  PoW solution may propose, and a winning block makes its
  proposer a validator with 5 bonded stake. Note the reward
  is bonded, never spendable: mining alone never gives you
  tokens to transfer or bond with — for spendable tokens
  use the faucet (§6). The testnet exists to exercise the
  code, not to pre-distribute mainnet value.
