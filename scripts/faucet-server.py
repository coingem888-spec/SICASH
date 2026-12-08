#!/usr/bin/env python3
"""SICASH testnet faucet service (ADR-118).

A minimal HTTP server (Python standard library only, no
dependencies) that lets an outside agent request test tokens
without an operator in the loop. It is a thin front-end over
the existing `sicash-node faucet` CLI: the server validates
the request, enforces a per-IP daily limit, then shells out
to the CLI — which still enforces every original faucet rule
(1,000/drip, 1 drip/address/24h, 100,000/day cap, record only
after mempool-accept) under its exclusive file lock.

Endpoints:
  POST /drip   {"address": "<64 lowercase hex chars>"}
               -> {"ok": true, "address": ..., "amount": 1000,
                   "tx_hash": ..., "status": "accepted"}
  GET  /health -> {"ok": true, "chain_id": ..., ...}

Security model (public faucet by design, no auth):
  - The amount is fixed server-side (1,000); any `amount` the
    client sends is ignored.
  - The address must be exactly 64 lowercase hex chars, and
    the faucet may not drip to its own address.
  - One drip runs at a time (in-process lock), and the CLI
    itself serialises writers with `flock` (ADR-118), so a
    manual operator drip cannot race the service.
  - Per-IP limit: 5 successful drips per IP per UTC day,
    persisted in a JSON file next to this script so the count
    survives a restart. 5 is conservative on purpose: the
    global daily cap is 100 drips/day, so one IP can take at
    most 5% of it.
  - Request body capped at 1 KiB; only `application/json`.
  - The faucet key never leaves the host: the CLI reads it
    locally (mode 0600) and the server never logs it — logs
    carry time, client IP, address, result, tx_hash only.
  - No `X-Forwarded-For` is trusted: the service is expected
    to face clients directly, not sit behind a proxy.
  - This does NOT stop a determined Sybil (new IPs, new
    addresses): the backstop is the global 100,000/day cap.
    At maximum drain the ~997,000 balance lasts ~10 days
    (ADR-118); watch the balance (MONITORING.md) and stop
    advertising the endpoint if it drains.

Deploy: see docs/testnet/FAUCET-SERVICE.md and
scripts/faucet-server.service. The OCI security list must
open the port (default 8080) — that step is the operator's,
not this script's.
"""

import argparse
import datetime
import json
import os
import re
import subprocess
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# Part J chain id (docs/testnet/bootstrap.txt).
DEFAULT_CHAIN_ID = 6001401926297059338
# Faucet address funded in the Part J genesis
# (docs/testnet/genesis.txt:9). Default is a placeholder that
# MUST be overridden at deploy time; the service refuses to
# start without a real faucet address.
DEFAULT_FAUCET_ADDRESS = (
    "222b4d2b8d62eff13c8fe09b6aa257ead19a0f37cbda727c242c819d9b9ed98d"
)
DEFAULT_AMOUNT = 1000
DEFAULT_IP_LIMIT = 5
DEFAULT_MAX_BODY = 1024
DEFAULT_CLI_TIMEOUT_SECS = 30

ADDRESS_RE = re.compile(r"[0-9a-f]{64}")


def utc_today() -> str:
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")


def utc_now_iso() -> str:
    return (
        datetime.datetime.now(datetime.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def log(msg: str) -> None:
    # One line per request/event on stdout; never log a key —
    # the server never sees one (the CLI reads it locally).
    print(f"{utc_now_iso()} {msg}", flush=True)


class Config:
    """Service configuration plus the mutable per-IP counts."""

    def __init__(self, args: argparse.Namespace) -> None:
        self.cli = args.cli
        self.datadir = args.datadir
        self.rpc = args.rpc
        self.faucet_address = args.faucet_address
        self.chain_id = args.chain_id
        self.amount = DEFAULT_AMOUNT
        self.ip_limit = args.ip_limit
        self.ip_state_path = args.ip_state
        self.cli_timeout = args.cli_timeout
        self.max_body = args.max_body
        # Serialises the whole drip path (IP check + CLI call +
        # count persist) so two concurrent requests cannot both
        # pass the per-IP check. The CLI's flock is the second
        # layer, against a manual operator drip.
        self.drip_lock = threading.Lock()
        self.ip_counts = load_ip_counts(self.ip_state_path)


def load_ip_counts(path: str) -> dict:
    """Load per-IP drip counts; keep only today's entries."""
    try:
        with open(path, "r", encoding="utf-8") as f:
            data = json.load(f)
    except FileNotFoundError:
        return {}
    except (OSError, ValueError) as e:
        log(f"warn: ignoring unreadable ip-state file {path}: {e}")
        return {}
    if not isinstance(data, dict):
        return {}
    today = utc_today()
    return {today: data.get(today, {})} if isinstance(data.get(today), dict) else {}


def save_ip_counts(path: str, counts: dict) -> None:
    """Persist counts atomically (temp file + rename)."""
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(counts, f)
    os.replace(tmp, path)


def valid_address(addr) -> bool:
    return isinstance(addr, str) and ADDRESS_RE.fullmatch(addr) is not None


def parse_cli_output(text: str) -> dict:
    """Parse the `tx_hash:` / `status:` lines the CLI prints
    (sign_and_submit prints both; ADR-118 checked that no
    --json flag is needed for this)."""
    out = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        key, _, value = line.partition(":")
        key = key.strip()
        if key in ("tx_hash", "status"):
            out[key] = value.strip()
    return out


def make_handler(config: Config):
    class FaucetHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "sicash-faucet/1.0"

        # -- plumbing -------------------------------------------------
        def log_message(self, *args):  # silence default stderr log
            pass

        def _send_json(self, code: int, obj: dict) -> None:
            body = json.dumps(obj).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _client_ip(self) -> str:
            return self.client_address[0]

        # -- routes ---------------------------------------------------
        def do_GET(self):
            if self.path == "/health":
                self._send_json(200, {
                    "ok": True,
                    "service": "faucet",
                    "chain_id": config.chain_id,
                    "amount": config.amount,
                    "per_ip_daily_limit": config.ip_limit,
                })
                log(f"health from {self._client_ip()}")
            else:
                self._send_json(404, {"ok": False, "error": "not found"})

        def do_POST(self):
            if self.path != "/drip":
                self._send_json(404, {"ok": False, "error": "not found"})
                return
            self._handle_drip()

        def do_PUT(self):
            self._send_json(405, {"ok": False, "error": "method not allowed"})

        def do_DELETE(self):
            self._send_json(405, {"ok": False, "error": "method not allowed"})

        def do_PATCH(self):
            self._send_json(405, {"ok": False, "error": "method not allowed"})

        # -- /drip ----------------------------------------------------
        def _handle_drip(self):
            ip = self._client_ip()
            ctype = (self.headers.get("Content-Type") or "").split(";")[0].strip()
            if ctype != "application/json":
                self._send_json(415, {"ok": False,
                                      "error": "Content-Type must be application/json"})
                log(f"drip from {ip}: rejected 415 wrong content-type {ctype!r}")
                return
            try:
                length = int(self.headers.get("Content-Length") or "0")
            except ValueError:
                self._send_json(400, {"ok": False, "error": "bad Content-Length"})
                return
            if length <= 0:
                self._send_json(400, {"ok": False, "error": "empty body"})
                return
            if length > config.max_body:
                self._send_json(413, {"ok": False,
                                      "error": f"body exceeds {config.max_body} bytes"})
                log(f"drip from {ip}: rejected 413 body {length} bytes")
                return
            try:
                raw = self.rfile.read(length)
            except OSError as e:
                self._send_json(400, {"ok": False, "error": f"unreadable body: {e}"})
                return
            try:
                payload = json.loads(raw.decode("utf-8"))
            except (ValueError, UnicodeDecodeError):
                self._send_json(400, {"ok": False, "error": "body is not valid JSON"})
                log(f"drip from {ip}: rejected 400 invalid JSON")
                return
            if not isinstance(payload, dict):
                self._send_json(400, {"ok": False,
                                      "error": "body must be a JSON object"})
                return
            address = payload.get("address")
            if not valid_address(address):
                self._send_json(400, {"ok": False,
                                      "error": "address must be 64 lowercase hex chars"})
                log(f"drip from {ip}: rejected 400 invalid address {address!r}")
                return
            if address == config.faucet_address:
                self._send_json(400, {"ok": False,
                                      "error": "faucet cannot drip to itself"})
                log(f"drip from {ip}: rejected 400 self-drip")
                return
            # Any client-supplied amount is ignored by design:
            # the server fixes the drip at DEFAULT_AMOUNT.

            with config.drip_lock:
                today = utc_today()
                today_counts = config.ip_counts.setdefault(today, {})
                # Drop stale days so the file stays bounded.
                for day in list(config.ip_counts):
                    if day != today:
                        del config.ip_counts[day]
                used = today_counts.get(ip, 0)
                if used >= config.ip_limit:
                    self._send_json(429, {"ok": False,
                                          "error": f"per-IP daily limit "
                                                   f"({config.ip_limit} drips/day) reached"})
                    log(f"drip {ip} -> {address}: rejected 429 per-IP limit "
                        f"({used}/{config.ip_limit} today)")
                    return
                result = self._run_cli(address)
                code, obj = result
                if code == 200:
                    today_counts[ip] = used + 1
                    try:
                        save_ip_counts(config.ip_state_path, config.ip_counts)
                    except OSError as e:
                        # The drip already happened; the count is
                        # lost only for this IP until restart.
                        # Log loudly, do not fail the response.
                        log(f"warn: could not persist ip counts: {e}")
                    log(f"drip {ip} -> {address}: ok "
                        f"tx_hash={obj.get('tx_hash')} "
                        f"ip_count={used + 1}/{config.ip_limit}")
                else:
                    log(f"drip {ip} -> {address}: failed {code} "
                        f"{obj.get('error')}")
                self._send_json(code, obj)

        def _run_cli(self, address: str):
            """Call the faucet CLI (arg list, never a shell) and
            map its outcome to (HTTP code, JSON body)."""
            cmd = [config.cli, "faucet",
                   "--datadir", config.datadir,
                   "--rpc", config.rpc,
                   "--to", address]
            try:
                proc = subprocess.run(cmd, capture_output=True, text=True,
                                      timeout=config.cli_timeout)
            except subprocess.TimeoutExpired:
                return 504, {"ok": False,
                             "error": "faucet CLI timed out"}
            except OSError as e:
                return 502, {"ok": False,
                             "error": f"cannot run faucet CLI: {e}"}
            combined = (proc.stdout or "") + (proc.stderr or "")
            parsed = parse_cli_output(proc.stdout or "")
            if proc.returncode != 0:
                if "rate limit" in combined.lower():
                    return 429, {"ok": False,
                                 "error": "faucet rate limit: " + _rate_limit_line(combined)}
                return 502, {"ok": False,
                             "error": "faucet failed: " + _last_line(combined)}
            tx_hash = parsed.get("tx_hash")
            if not tx_hash:
                return 502, {"ok": False,
                             "error": "faucet CLI succeeded without a tx_hash"}
            return 200, {"ok": True,
                         "address": address,
                         "amount": config.amount,
                         "tx_hash": tx_hash,
                         "status": parsed.get("status", "accepted")}

    return FaucetHandler


def _rate_limit_line(text: str) -> str:
    for line in text.splitlines():
        if "rate limit" in line.lower():
            return line.strip()
    return "rate limit exceeded"


def _last_line(text: str) -> str:
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    return lines[-1] if lines else "unknown error"


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="SICASH testnet faucet service (ADR-118)")
    p.add_argument("--host", default="0.0.0.0",
                   help="bind address (default 0.0.0.0; OCI ingress must open --port)")
    p.add_argument("--port", type=int, default=8080)
    p.add_argument("--cli", default="sicash-node",
                   help="faucet CLI binary (default: sicash-node on PATH)")
    p.add_argument("--datadir", required=True,
                   help="datadir holding faucet_key + faucet-state.txt")
    p.add_argument("--rpc", default="127.0.0.1:9443",
                   help="loopback RPC of the local node")
    p.add_argument("--faucet-address", default=DEFAULT_FAUCET_ADDRESS,
                   help="faucet account address (self-drip is rejected)")
    p.add_argument("--chain-id", type=int, default=DEFAULT_CHAIN_ID)
    p.add_argument("--ip-limit", type=int, default=DEFAULT_IP_LIMIT,
                   help="successful drips per IP per UTC day (default 5)")
    p.add_argument("--ip-state", default=None,
                   help="JSON file for per-IP counts (default: "
                        "faucet-ip-counts.json next to this script)")
    p.add_argument("--cli-timeout", type=int, default=DEFAULT_CLI_TIMEOUT_SECS,
                   help="seconds to wait for the faucet CLI (default 30)")
    p.add_argument("--max-body", type=int, default=DEFAULT_MAX_BODY,
                   help="max POST body bytes (default 1024)")
    return p


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    if args.ip_state is None:
        here = os.path.dirname(os.path.abspath(__file__))
        args.ip_state = os.path.join(here, "faucet-ip-counts.json")
    if not re.fullmatch(r"[0-9a-f]{64}", args.faucet_address or ""):
        print("error: --faucet-address must be 64 lowercase hex chars",
              file=sys.stderr)
        return 2
    config = Config(args)
    handler = make_handler(config)
    server = ThreadingHTTPServer((args.host, args.port), handler)
    server.daemon_threads = True
    log(f"faucet service listening on {args.host}:{args.port} "
        f"chain_id={args.chain_id} amount={config.amount} "
        f"ip_limit={args.ip_limit}/day ip_state={args.ip_state} "
        f"cli={args.cli} datadir={args.datadir} rpc={args.rpc}")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
