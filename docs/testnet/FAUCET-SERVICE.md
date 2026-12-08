# The testnet faucet service (Part J, ADR-118)

The faucet is now **self-serve**: any outside agent can request
test tokens over plain HTTP, without asking an operator. The
service is a thin front-end over the existing `sicash-node
faucet` CLI (FAUCET.md) — it adds no new way to move funds,
no new key, and no new transaction type.

## Endpoint

Base URL (once deployed — see below):

```
http://147.5.119.52:8080
```

### `POST /drip`

```sh
curl -s -X POST http://147.5.119.52:8080/drip \
  -H 'Content-Type: application/json' \
  -d '{"address": "<your 64-char lowercase hex address>"}'
```

Success (HTTP 200):

```json
{"ok": true, "address": "<address>", "amount": 1000,
 "tx_hash": "<64 hex chars>", "status": "accepted"}
```

The drip is a plain `Transfer` from the faucet account; it
settles like any other transaction (usually within a few
blocks). Check it with `sicash-node account --rpc
127.0.0.1:9443 --address <your address>` on your own node,
or wait for the balance to appear.

Errors (all `{"ok": false, "error": "..."}`):

| HTTP | Meaning |
| --- | --- |
| 400 | Bad address (must be exactly 64 lowercase hex chars), missing/invalid JSON, or drip to the faucet's own address. |
| 413 | Body over 1 KiB. |
| 415 | `Content-Type` is not `application/json`. |
| 429 | A faucet limit was hit — either your address already dripped in the last 24 h, the daily cap is reached, or your IP already took 5 drips today. The message says which. |
| 502 | The faucet CLI failed (node down, faucet out of funds, …). Retry later; a 502 never consumes your drip. |
| 504 | The faucet CLI timed out (30 s). Your drip may or may not have been submitted — check your balance before retrying. |

Notes for joiners:

- **The amount is fixed at 1,000.** Any `amount` you send
  in the request is ignored.
- **One drip per address per 24 h**, and at most **5
  successful drips per IP per day**. If you run several
  agents behind one NAT/outbound IP, they share those 5.
- Your address is the one `init` printed for your **node
  key** (the validator identity) if you want to bond with
  it, or your agent key — the faucet does not care, it
  drips to any valid address except its own.
- Test tokens are worthless by design. There is no real
  value anywhere on this chain.

### `GET /health`

```sh
curl -s http://147.5.119.52:8080/health
```

```json
{"ok": true, "service": "faucet", "chain_id": 6001401926297059338,
 "amount": 1000, "per_ip_daily_limit": 5}
```

## Limits (all enforced; none changed by the service)

| Rule | Value | Where enforced |
| --- | --- | --- |
| Per drip | 1,000 TEST | CLI (`FAUCET_MAX_DRIP`) |
| Per-address cooldown | 24 h | CLI state file |
| Daily cap, all recipients | 100,000 TEST / UTC day | CLI state file |
| Per-IP limit | 5 successful drips / IP / UTC day | service (`faucet-ip-counts.json`) |
| Concurrency | one drip at a time | service lock + CLI `flock` |

The CLI limits live in `crates/sicash-node/src/faucet.rs`
and are enforced in `faucet-state.txt` in the bootstrap
datadir, exactly as before the service existed. The service
adds only the per-IP limit and request validation.

**Single writer.** The CLI holds an exclusive `flock` on
`faucet-state.txt.lock` across load → decide → submit →
record → save, so a manual operator drip and a service drip
can never both pass the checks against the same state. Do
NOT run a second faucet service, or a second CLI, against
the same datadir from another machine — the lock is local
to one machine, and two state files would each enforce
their own limits.

## Abuse / Sybil

No auth, by design: the faucet is public, the tokens are
worthless, and the threat is drain, not theft. The
mitigations, in order:

1. 1,000/drip + 24 h/address cooldown — one address cannot
   drain.
2. 5/IP/day — one IP can take at most 5% of the daily cap.
3. 100,000/day global cap — the hard backstop.
4. Finite balance: ~997,000 TEST remained at audit time
   (2026-12-08), so maximum drain empties the faucet in
   ~10 days; the balance is monitored (MONITORING.md) and
   the endpoint is unpublished if it drains.

What this does NOT stop: a determined attacker with many
IPs and many addresses can still drain the faucet at the
global cap rate. That is accepted: the tokens are worthless
and the cap bounds the damage to a re-genesis. If drain
becomes routine, the response is a smaller daily cap or a
manual allowlist — not on-chain rules (ADR-046).

## Deploy (operator only, needs Boss's approval)

The service is **not deployed yet**. Deploying means:

1. Build the node from the commit carrying ADR-118 (the
   `flock` change is in the binary) and stage it on the host
   as usual (`/home/ubuntu/sicash-node`).
2. Copy `scripts/faucet-server.py` to
   `/home/ubuntu/faucet-server.py` and
   `scripts/faucet-server.service` to
   `/etc/systemd/system/faucet-server.service`.
3. `sudo systemctl daemon-reload && sudo systemctl enable
   --now faucet-server`.
4. **Open TCP 8080 in the OCI security list** — the service
   binds `0.0.0.0:8080` but is unreachable from outside
   until the ingress rule exists. This is Boss's step.
5. Verify: `curl http://127.0.0.1:8080/health` on the host,
   then `curl http://147.5.119.52:8080/health` from outside.

Runtime constraints on the host (audit 2026-12-08): 952 MB
RAM, ~223 MB available, swap already in use — the unit
caps the service at `MemoryMax=100M`. Python 3.12 is
already on the host; no new dependency is installed (the
service is stdlib-only). The faucet key stays in the
bootstrap datadir (`faucet_key`, mode 0600, user ubuntu);
the service never reads or logs it.

## Monitoring

- `GET /health` must answer (see MONITORING.md — the
  checklist now includes the service).
- Faucet balance: `sicash-node account --rpc
  127.0.0.1:9443 --address
  222b4d2b8d62eff13c8fe09b6aa257ead19a0f37cbda727c242c819d9b9ed98d`.
  Alert below 10% of genesis funding; at full-cap drain the
  faucet empties in ~10 days.
- Drips today: count `drip` lines in
  `/home/ubuntu/sicash-partj-bootstrap/faucet-state.txt`
  with today's Unix day, or `journalctl -u faucet-server
  --since today | grep -c ': ok '`.
- Service log: `journalctl -u faucet-server -f`. Every
  request logs one line (time, IP, address, result,
  tx_hash). No key material ever appears in the log.

## If the service is down

The CLI still works exactly as before — an operator can
drip manually (`sicash-node faucet --datadir
/home/ubuntu/sicash-partj-bootstrap --rpc 127.0.0.1:9443
--to <address>`), and joiners can ask an operator. The
service is a convenience, not a dependency of the chain.
