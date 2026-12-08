# Faucet service deploy log — Part J (ADR-118)

Deploy date: 2026-12-08 08:03–08:14 +07 (01:03–01:14 UTC).
Approved by Boss 08:02 +07, 2026-12-08. No GitHub push/commit/pull
done by this deploy (read-only git).

## Build

- Built from commit `c7609348e1a816d0bf2635c311c9c0766ac85630`
  ("Self-serve join audits: outsider sim + code audit (ADR-118 evidence)").
  Diff vs `8ab0be8` (ADR-118) is docs-only (audit-code.md, audit-outsider.md).
- `cargo build --release --bin sicash-node` — exit 0 (incremental, ~2 s).
- Binary SHA256 (local target/release/sicash-node):
  `5cd50a05be5856866e02f5c9c206fbabb3d28f9141cb619578e4b9b8ab92dbc9`

## Binary swap (atomic mv, no restart)

- scp to host as `/home/ubuntu/sicash-node-adr118`; SHA256 on host matched
  local (`5cd50a05…dbc9`).
- `mv /home/ubuntu/sicash-node-adr118 /home/ubuntu/sicash-node` — OK.
  Old binary SHA was `941ef861908a56b38c8e35c704dd24025e4364a7dd129bba71d279426c4376e8`.
- `systemctl is-active sicash-node` = active. Service running since
  2026-12-07 07:06:34 UTC, PID 117685 (old process, old inode — untouched).
- Host RAM at deploy: 952 MB total, ~222 MB available.

## Faucet service

- No deviation between `scripts/faucet-server.service` and
  `docs/testnet/FAUCET-SERVICE.md`: script at `/home/ubuntu/faucet-server.py`,
  unit at `/etc/systemd/system/faucet-server.service`, MemoryMax=100M.
- `sudo systemctl daemon-reload && sudo systemctl enable --now faucet-server` — OK.
- `systemctl status faucet-server`: active (running) since 2026-12-08 01:04:23 UTC,
  PID 124491, Memory 20.3M (max 100M), CPU 519ms.
- Journal: clean, one startup line only, no errors:
  `faucet service listening on 0.0.0.0:8080 chain_id=6001401926297059338
  amount=1000 ip_limit=5/day ... rpc=127.0.0.1:9443`.
- Listening: `0.0.0.0:8080` confirmed via `ss`.

## Health checks

- Via SSH tunnel (VM local 18080 → host 8080): HTTP 200
  `{"ok": true, "service": "faucet", "chain_id": 6001401926297059338,
  "amount": 1000, "per_ip_daily_limit": 5}`.
- Via loopback on host (`curl http://127.0.0.1:8080/health`): HTTP 200, same body.
- Via PUBLIC `http://147.5.119.52:8080/health`: **NOT VERIFIED — blocked**.
  From this VM: direct curl times out (HTTP 000, 10 s) and proxy CONNECT
  to 8080/9333 also fails, but the VM egress proxy only permits port 22
  (CONNECT to 22 works, SSH banner received), so the VM-side tests are
  inconclusive for the OCI rule. From the host itself, curl to its own
  public IP fails fast: `No route to host` — the host nftables INPUT chain
  ends with `reject with icmp type host-prohibited` and only allows
  established/icmp/loopback/TCP-22 inbound. Port 8080 is NOT in the host
  firewall allowlist, so no external client can reach :8080 until a host
  firewall rule for TCP 8080 is added (in addition to the OCI rule Boss
  already opened). No firewall change was made by this deploy — needs
  Boss/coordinator decision. (Note: same rule also blocks NEW inbound
  TCP 9333; P2P works because the bootstrap dials out and those flows are
  `established`.)

## Drip test 1 — via tunnel (succeeded, settled)

- New test address (fresh init, scratch datadir
  `~/workspace/sicash-faucet-test2-datadir`, NODE address):
  `b00ec028908d214bef8bddda02de50a1d78e553ba91aef94fab38859d8c312ba`
  (NOT the old `835f3cb8…` address).
- `POST http://127.0.0.1:18080/drip` at 2026-12-08T01:04:51Z:
  `{"ok": true, "address": "b00ec028…", "amount": 1000,
  "tx_hash": "47ded2741b5cc291ffb6e0c962f718300ed449494a8b19f32cca675f9ab90b0c",
  "status": "accepted"}`.
- Settle: slow. At +2 min the bootstrap was still at height 1311
  (rounds cycling polka=nil — vote-split livelock signature) while the
  VM node had advanced to 1314; mempool on bootstrap held 1 tx.
  By 01:10:28Z both nodes agreed at height 1316, mempool 0 — chain
  healed on its own, no intervention.
- Verify at 01:10:28Z, BOTH RPCs (bootstrap 19443 and VM 9444):
  `exists: true, balance: 1000, nonce: 0`. Settle time ≈ 5.5 min
  (01:04:51Z → 01:10:28Z).
- Journal line: `drip 127.0.0.1 -> b00ec028…: ok
  tx_hash=47ded274… ip_count=1/5`.

## Drip test 2 — via PUBLIC endpoint (NOT DONE — blocked)

- Fresh address prepared for it (scratch datadir
  `~/workspace/sicash-faucet-test3-datadir`, NODE address):
  `dccfb3fa85d77d6da481ca347dd0f67ad4748482ccd9b44b141575240fe54ae5`
  (agent address `43ffc108b10628932fdf9b8c667e3fde58c7d92ee4a032794a7c1b278b5885bf`).
  No drip has been sent to this address yet — it is unused and ready.
- Not attempted: the public endpoint is unreachable from this VM and
  from the host itself (see Health checks / host firewall above).
  Needs: (1) host firewall rule allowing inbound TCP 8080, then
  (2) re-test `GET /health` and `POST /drip` to
  `http://147.5.119.52:8080` from a real external network (e.g. the
  live browser), using the prepared address above.

## State after deploy

- `sicash-node` (bootstrap): active, untouched, no restart.
- `faucet-server`: active, enabled, 20.3M RAM, serving on 127.0.0.1:8080
  and 0.0.0.0:8080.
- Chain Part J (6001401926297059338): height 1316 at 01:10:28Z, healthy.
- SSH tunnel 18080 → host 8080 left running on the VM
  (nohup ssh, ServerAliveInterval=15, ServerAliveCountMax=3, PID 7890).
- Watchdog untouched. No mint, no chain-param change, no GitHub action.
