# SICASH local block explorer (ADR-121)

A read-only web explorer for the Part J public testnet: chain
status, recent blocks, block / transaction / account detail,
and search — in the browser, in Vietnamese, with no build
step and no dependencies (Python standard library only).

It is a **local operator tool**, not a public service. It
binds `127.0.0.1` only and refuses anything else.

## How it fits together

```
browser ──HTTP──> explorer-server.py (127.0.0.1:8081)
                      │  read-only RPC allowlist only
                      ▼
                  query node (sicash-node --no-mine,
                              RPC 127.0.0.1:9450, P2P 127.0.0.1:9337)
                      │  syncs from the bootstrap peer
                      ▼
                  Part J chain (chain id 6001401926297059338)
```

- The **query node** is a normal `sicash-node` built from the
  repo, running with `--no-mine`. It validates and follows
  the chain but never proposes blocks, never bonds, never
  drips. It is not a validator and holds no stake.
- The **explorer server** (`scripts/explorer-server.py`)
  proxies only six read-only RPC methods (`health`,
  `node_status`, `get_account`, `get_validator`, `get_tx`,
  `get_block`). The allowlist is enforced in one place
  (`rpc_call`); there is no generic RPC proxy and no POST.
  All user input is validated before it reaches the RPC.

## Run it

On the operator VM everything lives in
`~/workspace/sicash-explorer-node/` (binary, datadir, logs,
`start.sh`):

```sh
~/workspace/sicash-explorer-node/start.sh   # idempotent
curl http://127.0.0.1:8081/api/status
# then open http://127.0.0.1:8081/ in a browser
```

`start.sh` starts the query node if RPC 9450 does not answer
and the explorer server if `/api/status` does not answer; a
cron upkeep job calls it so both survive VM cell
replacements. Running it twice starts nothing twice.

From scratch (any machine with the repo):

```sh
cargo build --release --offline --bin sicash-node
./target/release/sicash-node init --datadir <dir> \
    --chain-id 6001401926297059338 \
    --genesis docs/testnet/genesis.txt
# in <dir>/config.toml set:
#   listen_addr = "127.0.0.1:9337"
#   bootstrap   = "127.0.0.1:19333"   (or the bootstrap peer)
#   rpc_addr    = "127.0.0.1:9450"
./target/release/sicash-node run --datadir <dir> --no-mine
python3 scripts/explorer-server.py --rpc 127.0.0.1:9450 --port 8081
```

Wait for the query node to sync to the tip (compare its
`health` height/state_root with a validator's) before
trusting explorer answers about recent blocks.

## Ports

| Port | What | Binding |
|---|---|---|
| 8081 | explorer HTTP (UI + JSON API) | 127.0.0.1 only |
| 9450 | query node RPC | 127.0.0.1 only |
| 9337 | query node P2P listen | 127.0.0.1 only |

## Warning: never expose this publicly

The node RPC has **no authentication** (ADR-033/044): anyone
who can reach it can submit transactions. The explorer's
allowlist protects the explorer's own surface, but the RPC
port behind it must stay on loopback, and the explorer
itself must stay local. A public explorer needs a separate
security and hosting decision (ADR-121) — read-only RPC
hardening, rate limits, a host that is not the operator's
VM. Do not open firewall ports for 8081/9450/9337.

## JSON API

All GET, all JSON. Errors are `{"error": "..."}` with a
matching HTTP status (400 bad input, 404 absent block, 502
node RPC failure).

| Endpoint | Returns |
|---|---|
| `GET /api/status` | `{chain_id, height, state_root, peers, healthy, seconds_since_last_block, bonded_stake_total, epoch}` |
| `GET /api/blocks?limit=20&before=<height>` | `{blocks: [{height, hash, parent_hash, state_root, tx_count}]}` newest first; `before` pages to strictly older blocks. `limit` 1–100. |
| `GET /api/block/<height-or-64hex-hash>` | block detail incl. `txs: [{hash, kind, sender, nonce, ...kind fields}]`; 404 JSON if absent |
| `GET /api/tx/<64hex>` | the `get_tx` result mirrored; unknown hash is `found: false` at HTTP 200 |
| `GET /api/account/<64hex>` | account fields (`exists, balance, nonce, pending, points`) merged with `validator` fields when bonded (`validator: null` otherwise) |
| `GET /api/search?q=<input>` | `{type: "block"\|"tx"\|"account"\|"not_found", ...}` — digits = height; 64-hex tries tx, then block hash, then an existing account |

Notes:

- `pending` in a tx answer is **node-local**: there is no
  mempool gossip (ADR-036), so a transaction pending on
  another node reads as not found here until it finalizes.
- Tx/block lookups are linear scans on the query node
  (ADR-120) — fine at testnet scale; an index is future work
  that belongs with a public explorer.
- A 64-hex string is always read as a hash/address, even
  when it is all digits (`000…0` is the zero hash, not
  height 0); shorter digit strings are heights.

## Tests

```sh
python3 -m unittest scripts.test_explorer_server -v
```

Stdlib only, stub RPC, no live chain needed.
