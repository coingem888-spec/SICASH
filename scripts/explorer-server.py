#!/usr/bin/env python3
"""SICASH local block explorer (ADR-121).

A minimal web explorer (Python standard library only, no
dependencies) that lets an operator look at the chain with
their eyes: chain status, recent blocks, block / transaction /
account detail, and search. It is a read-only front-end over a
dedicated query node's operator RPC
(`crates/sicash-node/src/rpc.rs`): every answer is built from
RPC replies, nothing is stored, and no consensus or node code
is touched.

Architecture: the explorer talks to a *query node* — a normal
`sicash-node` running with `--no-mine` that follows the chain
and answers reads (see docs/testnet/EXPLORER.md). The explorer
never talks to a validator directly and never submits
anything.

Security model (local tool by design, no auth):
  - Binds **loopback only** (`127.0.0.1:8081` by default). A
    non-loopback `--bind` is refused unconditionally: the
    explorer must never become a public service by accident.
    Making it public is a separate security/hosting decision
    (ADR-121), not a flag flip.
  - The node RPC has **no authentication** (ADR-033/044):
    anyone who can reach it can submit transactions. That is
    why the RPC port itself must never be exposed, and why
    this explorer proxies **only an allowlist of read-only
    methods** (health, node_status, get_account,
    get_validator, get_tx, get_block). The allowlist is
    enforced in one place (`rpc_call`), so no endpoint can
    bypass it. GET only: there is no generic RPC proxy.
  - Every user input is validated before it reaches the RPC:
    hashes/addresses must be 64 hex chars, heights and limits
    must be sane integers. Bad input is a JSON error, never a
    crash and never an RPC call.
  - RPC timeout is 10 s. A node error, a timeout, or a dead
    node becomes a JSON error reply — the server never
    crashes on a bad node.
  - The HTML page is one self-contained file (inline CSS/JS,
    no external resources) and renders RPC data with
    `textContent` only, never `innerHTML`, so chain data
    cannot inject markup into the page.

API (all GET, all JSON):
  GET /api/status
      -> {chain_id, height, state_root, peers, healthy,
          seconds_since_last_block, bonded_stake_total, epoch}
  GET /api/blocks?limit=20&before=<height>
      -> {blocks: [{height, hash, parent_hash, state_root,
          tx_count}]} newest first; `before` pages to blocks
          strictly older than that height.
  GET /api/block/<height-or-64hex-hash>
      -> block detail incl. txs: [{hash, kind, sender, nonce,
          ...kind-specific fields}]. 404 JSON if absent.
  GET /api/tx/<64hex>
      -> the get_tx result mirrored (found/status/kind/...).
          An unknown hash is found:false at HTTP 200 — absence
          is a normal answer, not an error.
  GET /api/account/<64hex>
      -> account fields (exists, balance, nonce, pending,
          points) merged with validator fields when the
          address is a validator (validator: {...} | null).
  GET /api/search?q=<input>
      -> {type: "block"|"tx"|"account"|"not_found", ...}:
          digits = block height; 64-hex tries tx, then block
          hash, then an existing account.

Errors are {"error": "..."} with a matching HTTP status
(400 bad input, 404 absent block, 502 node RPC failure).

Run: see docs/testnet/EXPLORER.md.
"""

import argparse
import datetime
import http.client
import ipaddress
import json
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, unquote, urlsplit

DEFAULT_BIND = "127.0.0.1"
DEFAULT_PORT = 8081
DEFAULT_RPC = "127.0.0.1:9450"
RPC_TIMEOUT_SECS = 10
BLOCKS_DEFAULT = 20
BLOCKS_MAX = 100
# Heights are u64 on the node; anything past i64 max cannot be
# a real height and must not reach the RPC (its JSON parser
# would reject it as a malformed call, not a clean answer).
MAX_HEIGHT = 2**63 - 1

# The only RPC methods this explorer will ever call. All are
# read-only queries; `submit_tx` and every other method are
# refused in `rpc_call` before any network traffic.
ALLOWED_METHODS = frozenset({
    "health",
    "node_status",
    "get_account",
    "get_validator",
    "get_tx",
    "get_block",
})

HEX64_RE = re.compile(r"[0-9a-f]{64}")


def utc_now_iso() -> str:
    return (
        datetime.datetime.now(datetime.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def log(msg: str) -> None:
    print(f"{utc_now_iso()} {msg}", flush=True)


class ForbiddenMethod(Exception):
    """Raised when a non-allowlisted RPC method is requested."""


class RpcError(Exception):
    """Raised when the node RPC fails or cannot be reached."""


class BadInput(Exception):
    """Raised for invalid user input; maps to HTTP 400."""


def valid_hex64(value) -> bool:
    return isinstance(value, str) and HEX64_RE.fullmatch(value) is not None


def parse_hex64(raw: str, what: str) -> str:
    value = raw.strip().lower()
    if not valid_hex64(value):
        raise BadInput(f"'{what}' must be 64 hex chars")
    return value


def parse_height(raw: str, what: str = "height") -> int:
    text = raw.strip()
    if not text.isdigit():
        raise BadInput(f"'{what}' must be a non-negative integer")
    value = int(text)
    if value > MAX_HEIGHT:
        raise BadInput(f"'{what}' is too large")
    return value


def parse_limit(query: dict) -> int:
    raw = query.get("limit", [str(BLOCKS_DEFAULT)])[0]
    text = raw.strip()
    if not text.isdigit():
        raise BadInput("'limit' must be an integer")
    value = int(text)
    if value < 1 or value > BLOCKS_MAX:
        raise BadInput(f"'limit' must be between 1 and {BLOCKS_MAX}")
    return value


def is_loopback(bind: str) -> bool:
    try:
        return ipaddress.ip_address(bind).is_loopback
    except ValueError:
        return False


class Config:
    def __init__(self, args: argparse.Namespace) -> None:
        self.bind = args.bind
        self.port = args.port
        host, _, port = args.rpc.rpartition(":")
        if not host or not port.isdigit():
            raise ValueError(f"--rpc must be host:port, got {args.rpc!r}")
        self.rpc_host = host
        self.rpc_port = int(port)
        self.rpc_timeout = args.rpc_timeout

    def rpc_call(self, method: str, params: dict):
        """Call one allowlisted read-only RPC method and return
        its `result`. Raises ForbiddenMethod for anything off
        the allowlist (never forwarded) and RpcError for any
        node-side or transport failure."""
        if method not in ALLOWED_METHODS:
            raise ForbiddenMethod(
                f"method '{method}' is not allowed through the explorer "
                f"(read-only allowlist only)")
        body = json.dumps({"method": method, "params": params}).encode("utf-8")
        conn = http.client.HTTPConnection(
            self.rpc_host, self.rpc_port, timeout=self.rpc_timeout)
        try:
            conn.request("POST", "/", body=body, headers={
                "Content-Type": "application/json",
                "Content-Length": str(len(body)),
                "Connection": "close",
            })
            resp = conn.getresponse()
            raw = resp.read()
        except OSError as e:
            raise RpcError(
                f"cannot reach node RPC at {self.rpc_host}:{self.rpc_port}: {e}")
        finally:
            conn.close()
        try:
            reply = json.loads(raw.decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            raise RpcError("node RPC reply is not valid JSON")
        if not isinstance(reply, dict) or "ok" not in reply:
            raise RpcError("malformed node RPC reply (no ok field)")
        if reply["ok"] is True:
            if "result" not in reply:
                raise RpcError("node RPC reply has no result")
            return reply["result"]
        raise RpcError(str(reply.get("error") or "node RPC error"))


def block_summary(block: dict) -> dict:
    return {
        "height": block["height"],
        "hash": block["hash"],
        "parent_hash": block["prev_hash"],
        "state_root": block["state_root"],
        "tx_count": block["tx_count"],
    }


def tx_entry(tx: dict) -> dict:
    """One tx inside a block detail: the get_tx fields minus
    the lookup envelope (found/status/block_*), tx_hash
    renamed to hash."""
    entry = {"hash": tx["tx_hash"]}
    for key, value in tx.items():
        if key in ("found", "status", "tx_hash",
                   "block_height", "block_hash", "tx_index"):
            continue
        entry[key] = value
    return entry


def make_handler(config: Config):
    class ExplorerHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "sicash-explorer/1.0"

        # -- plumbing -------------------------------------------------
        def log_message(self, *args):  # silence default stderr log
            pass

        def _send(self, code: int, body: bytes, content_type: str) -> None:
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _send_json(self, code: int, obj: dict) -> None:
            self._send(code, json.dumps(obj).encode("utf-8"),
                       "application/json")

        def _error(self, code: int, message: str) -> None:
            self._send_json(code, {"error": message})

        def _rpc(self, method: str, params: dict):
            """rpc_call with the explorer's error mapping:
            RpcError -> 502 JSON. ForbiddenMethod is an
            internal bug (only allowlisted calls exist), so it
            surfaces as a 500 rather than being forwarded."""
            try:
                return config.rpc_call(method, params)
            except ForbiddenMethod as e:
                log(f"internal: {e}")
                raise RpcError(str(e))

        # -- routes ---------------------------------------------------
        def do_GET(self):
            try:
                self._route_get()
            except BadInput as e:
                self._error(400, str(e))
            except RpcError as e:
                self._error(502, f"node RPC error: {e}")
            except Exception as e:  # last-resort guard: never crash
                log(f"error handling {self.path}: {e}")
                try:
                    self._error(500, f"internal explorer error: {e}")
                except OSError:
                    pass

        def _route_get(self):
            parts = urlsplit(self.path)
            path = parts.path
            query = parse_qs(parts.query)
            if path == "/":
                self._send(200, INDEX_HTML.encode("utf-8"),
                           "text/html; charset=utf-8")
                return
            if path == "/api/status":
                self._handle_status()
                return
            if path == "/api/blocks":
                self._handle_blocks(query)
                return
            if path.startswith("/api/block/"):
                self._handle_block(unquote(path[len("/api/block/"):]))
                return
            if path.startswith("/api/tx/"):
                self._handle_tx(unquote(path[len("/api/tx/"):]))
                return
            if path.startswith("/api/account/"):
                self._handle_account(unquote(path[len("/api/account/"):]))
                return
            if path == "/api/search":
                self._handle_search(query)
                return
            self._error(404, "not found")

        def do_POST(self):
            self._error(405, "method not allowed (explorer is GET-only)")

        def do_PUT(self):
            self._error(405, "method not allowed (explorer is GET-only)")

        def do_DELETE(self):
            self._error(405, "method not allowed (explorer is GET-only)")

        def do_PATCH(self):
            self._error(405, "method not allowed (explorer is GET-only)")

        # -- handlers -------------------------------------------------
        def _handle_status(self) -> None:
            health = self._rpc("health", {})
            status = self._rpc("node_status", {})
            bonded = status.get("bonded_stake_total")
            try:
                bonded = int(bonded)
            except (TypeError, ValueError):
                pass  # keep the node's decimal string as-is
            self._send_json(200, {
                "chain_id": health["chain_id"],
                "height": health["height"],
                "state_root": health["state_root"],
                "peers": health["peers"],
                "healthy": health["healthy"],
                "seconds_since_last_block": health["seconds_since_last_block"],
                "bonded_stake_total": bonded,
                "epoch": health["epoch"],
            })

        def _handle_blocks(self, query: dict) -> None:
            limit = parse_limit(query)
            health = self._rpc("health", {})
            tip = health["height"]
            if "before" in query:
                before = parse_height(query["before"][0], "before")
                start = min(before - 1, tip)
            else:
                start = tip
            blocks = []
            height = start
            while height >= 0 and len(blocks) < limit:
                block = self._rpc("get_block", {"height": height})
                if isinstance(block, dict) and block.get("found"):
                    blocks.append(block_summary(block))
                height -= 1
            self._send_json(200, {"blocks": blocks})

        def _get_block(self, ref: str):
            """Resolve a block ref (digits = height, 64-hex =
            hash) to the get_block result, or None if absent."""
            text = ref.strip()
            # 64-hex is a hash even when all digits (the zero
            # hash is not height 0); shorter digit strings are
            # heights.
            if valid_hex64(text.lower()):
                params = {"hash": parse_hex64(text, "block")}
            elif text.isdigit():
                params = {"height": parse_height(text)}
            else:
                params = {"hash": parse_hex64(text, "block")}
            block = self._rpc("get_block", params)
            if not isinstance(block, dict) or not block.get("found"):
                return None
            return block

        def _block_detail(self, block: dict) -> dict:
            txs = []
            for tx_hash in block.get("tx_hashes", []):
                tx = self._rpc("get_tx", {"hash": tx_hash})
                if isinstance(tx, dict) and tx.get("found"):
                    txs.append(tx_entry(tx))
                else:
                    txs.append({"hash": tx_hash, "kind": "unknown"})
            return {
                "height": block["height"],
                "hash": block["hash"],
                "parent_hash": block["prev_hash"],
                "state_root": block["state_root"],
                "tx_root": block["tx_root"],
                "timestamp": block["timestamp"],
                "proposer": block["proposer"],
                "tx_count": block["tx_count"],
                "txs": txs,
            }

        def _handle_block(self, ref: str) -> None:
            block = self._get_block(ref)
            if block is None:
                self._error(404, "block not found")
                return
            self._send_json(200, self._block_detail(block))

        def _handle_tx(self, ref: str) -> None:
            tx_hash = parse_hex64(ref, "tx hash")
            tx = self._rpc("get_tx", {"hash": tx_hash})
            # Mirror the get_tx result, including found:false —
            # an unknown hash is a normal answer, not an error.
            self._send_json(200, tx)

        def _handle_account(self, ref: str) -> None:
            address = parse_hex64(ref, "address")
            account = self._rpc("get_account", {"address": address})
            validator = None
            try:
                validator = self._rpc("get_validator", {"address": address})
            except RpcError as e:
                if "unknown validator" not in str(e):
                    raise
            self._send_json(200, {
                "address": account["address"],
                "exists": account["exists"],
                "balance": account["balance"],
                "nonce": account["nonce"],
                "pending": account["pending"],
                "points": account["points"],
                "next_nonce": account.get("next_nonce"),
                "is_validator": validator is not None,
                "validator": validator,
            })

        def _handle_search(self, query: dict) -> None:
            values = query.get("q")
            q = values[0].strip() if values else ""
            if not q:
                raise BadInput("missing 'q' search input")
            lowered = q.lower()
            # A 64-hex string is a hash/address first, even when
            # it happens to be all digits ("000…0" is the zero
            # hash, never a height — no real height has 64
            # digits). Shorter digit strings are heights.
            if valid_hex64(lowered):
                tx = self._rpc("get_tx", {"hash": lowered})
                if isinstance(tx, dict) and tx.get("found"):
                    result = {"type": "tx", "hash": tx["tx_hash"]}
                    for key in ("status", "kind", "sender", "nonce",
                                "recipient", "amount", "block_height",
                                "block_hash"):
                        if key in tx:
                            result[key] = tx[key]
                    self._send_json(200, result)
                    return
                block = self._get_block(lowered)
                if block is not None:
                    summary = block_summary(block)
                    summary.update({
                        "type": "block",
                        "timestamp": block["timestamp"],
                        "proposer": block["proposer"],
                    })
                    self._send_json(200, summary)
                    return
                account = self._rpc("get_account", {"address": lowered})
                if account.get("exists"):
                    self._send_json(200, {
                        "type": "account",
                        "address": account["address"],
                        "exists": True,
                        "balance": account["balance"],
                        "nonce": account["nonce"],
                        "points": account["points"],
                    })
                    return
                self._send_json(200, {"type": "not_found", "query": q})
                return
            if q.isdigit():
                if int(q) <= MAX_HEIGHT:
                    block = self._get_block(q)
                    if block is not None:
                        summary = block_summary(block)
                        summary.update({
                            "type": "block",
                            "timestamp": block["timestamp"],
                            "proposer": block["proposer"],
                        })
                        self._send_json(200, summary)
                        return
                self._send_json(200, {"type": "not_found", "query": q})
                return
            self._send_json(200, {"type": "not_found", "query": q})

    return ExplorerHandler


INDEX_HTML = r"""<!DOCTYPE html>
<html lang="vi">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SICASH Explorer (local)</title>
<style>
  body { font-family: system-ui, sans-serif; margin: 0; background: #0f1419; color: #e6edf3; }
  header { padding: 16px 20px; background: #161c24; border-bottom: 1px solid #2a3441; }
  h1 { margin: 0 0 8px; font-size: 20px; }
  .stats { display: flex; flex-wrap: wrap; gap: 18px; font-size: 14px; }
  .stats b { color: #7ee0a3; }
  .bad { color: #ff7b72; }
  main { padding: 20px; max-width: 1000px; margin: 0 auto; }
  .search { display: flex; gap: 8px; margin-bottom: 20px; }
  .search input { flex: 1; padding: 10px; font-size: 14px; background: #161c24; color: #e6edf3; border: 1px solid #2a3441; border-radius: 6px; }
  .search button { padding: 10px 18px; font-size: 14px; background: #1f6feb; color: #fff; border: 0; border-radius: 6px; cursor: pointer; }
  table { width: 100%; border-collapse: collapse; font-size: 14px; }
  th, td { text-align: left; padding: 8px; border-bottom: 1px solid #2a3441; }
  tbody tr { cursor: pointer; }
  tbody tr:hover { background: #1a222d; }
  .mono { font-family: ui-monospace, monospace; font-size: 12px; word-break: break-all; }
  .card { background: #161c24; border: 1px solid #2a3441; border-radius: 8px; padding: 16px; margin-top: 20px; }
  .card h2 { margin-top: 0; font-size: 17px; }
  dl { display: grid; grid-template-columns: 200px 1fr; gap: 6px 12px; font-size: 14px; }
  dt { color: #9fb0c3; }
  dd { margin: 0; }
  a { color: #58a6ff; cursor: pointer; text-decoration: none; }
  a:hover { text-decoration: underline; }
  .err { color: #ff7b72; }
  .muted { color: #9fb0c3; font-size: 13px; }
  .pager { display: flex; gap: 8px; margin-top: 12px; }
  .pager button { padding: 8px 14px; font-size: 13px; background: #21262d; color: #e6edf3; border: 1px solid #2a3441; border-radius: 6px; cursor: pointer; }
  .pager button:disabled { opacity: 0.4; cursor: default; }
  ul.txs { list-style: none; padding: 0; }
  ul.txs li { padding: 6px 0; border-bottom: 1px solid #21262d; font-size: 13px; }
  .kind { color: #7ee0a3; }
</style>
</head>
<body>
<header>
  <h1>SICASH Explorer <span class="muted">(local, chỉ đọc)</span></h1>
  <div class="stats" id="stats"></div>
</header>
<main>
  <div class="search">
    <input id="q" type="text" placeholder="Nhập số block, hash giao dịch / block, hoặc địa chỉ (64 hex)…">
    <button id="go">Tìm</button>
  </div>
  <h2>Block</h2>
  <table>
    <thead><tr><th>Height</th><th>Hash</th><th>Parent</th><th>State root</th><th>Tx</th></tr></thead>
    <tbody id="blocks"></tbody>
  </table>
  <div class="pager">
    <button id="newer">← Mới nhất</button>
    <button id="older">Block cũ hơn →</button>
  </div>
  <div id="detail"></div>
</main>
<script>
"use strict";
// All API data is rendered with textContent / createElement
// only — never as raw markup — so chain data cannot inject HTML.
function el(tag, text, cls) {
  var e = document.createElement(tag);
  if (text !== undefined && text !== null) e.textContent = String(text);
  if (cls) e.className = cls;
  return e;
}
function short(s) { s = String(s); return s.length > 18 ? s.slice(0, 10) + "…" + s.slice(-6) : s; }
function fmtTime(ts) {
  var d = new Date(Number(ts) * 1000);
  return isNaN(d.getTime()) ? String(ts) : d.toLocaleString("vi-VN");
}
async function api(path) {
  var r = await fetch(path);
  var j = await r.json();
  if (!r.ok) throw new Error(j.error || ("HTTP " + r.status));
  return j;
}
function showError(msg) {
  var d = document.getElementById("detail");
  d.replaceChildren();
  var card = el("div", null, "card");
  card.appendChild(el("h2", "Lỗi"));
  card.appendChild(el("p", msg, "err"));
  d.appendChild(card);
}
function linkTo(kind, value) {
  var a = el("a", value, "mono");
  a.addEventListener("click", function () { lookup(kind, value); });
  return a;
}
function fieldList(rows) {
  // rows: [label, valueNodeOrText]
  var dl = el("dl");
  rows.forEach(function (row) {
    dl.appendChild(el("dt", row[0]));
    var dd = el("dd");
    if (row[1] && row[1].nodeType) dd.appendChild(row[1]);
    else dd.appendChild(el("span", row[1] === null || row[1] === undefined ? "—" : row[1], "mono"));
    dl.appendChild(dd);
  });
  return dl;
}
function detailCard(title, rows) {
  var d = document.getElementById("detail");
  d.replaceChildren();
  var card = el("div", null, "card");
  card.appendChild(el("h2", title));
  card.appendChild(fieldList(rows));
  d.appendChild(card);
  card.scrollIntoView({ behavior: "smooth" });
  return card;
}
async function showBlock(ref) {
  var b = await api("/api/block/" + encodeURIComponent(ref));
  var card = detailCard("Block " + b.height, [
    ["Height", b.height],
    ["Hash", el("span", b.hash, "mono")],
    ["Parent hash", linkTo("block", b.parent_hash)],
    ["State root", el("span", b.state_root, "mono")],
    ["Tx root", el("span", b.tx_root, "mono")],
    ["Proposer", linkTo("account", b.proposer)],
    ["Thời gian", fmtTime(b.timestamp)],
    ["Số giao dịch", b.tx_count]
  ]);
  card.appendChild(el("h3", "Giao dịch trong block (" + b.txs.length + ")"));
  if (b.txs.length === 0) card.appendChild(el("p", "Block trống.", "muted"));
  var ul = el("ul", null, "txs");
  b.txs.forEach(function (t) {
    var li = el("li");
    li.appendChild(linkTo("tx", t.hash));
    li.appendChild(el("span", "  "));
    li.appendChild(el("span", t.kind, "kind"));
    if (t.sender) {
      li.appendChild(el("span", "  từ "));
      var s = el("a", short(t.sender), "mono");
      s.addEventListener("click", function () { lookup("account", t.sender); });
      li.appendChild(s);
    }
    if (t.amount !== undefined) li.appendChild(el("span", "  · " + t.amount));
    ul.appendChild(li);
  });
  card.appendChild(ul);
}
async function showTx(hash) {
  var t = await api("/api/tx/" + encodeURIComponent(hash));
  if (!t.found) return showError("Không tìm thấy giao dịch với hash đó (chưa finalized, hoặc không tồn tại).");
  var statusText = t.status === "finalized" ? "Đã finalize"
    : t.status === "pending" ? "Đang chờ (mempool của node này)" : t.status;
  var rows = [
    ["Tx hash", el("span", t.tx_hash, "mono")],
    ["Trạng thái", statusText],
    ["Loại", t.kind],
    ["Người gửi", linkTo("account", t.sender)],
    ["Nonce", t.nonce]
  ];
  if (t.block_height !== undefined) {
    var bl = el("a", "Block " + t.block_height, "mono");
    bl.addEventListener("click", function () { lookup("block", String(t.block_height)); });
    rows.push(["Block", bl]);
    rows.push(["Vị trí trong block", t.tx_index]);
  }
  if (t.recipient) rows.push(["Người nhận", linkTo("account", t.recipient)]);
  if (t.amount !== undefined) rows.push(["Số tiền", t.amount]);
  ["pubkey", "task_kind", "task_id", "claim_id", "reason",
   "src_chain_id", "dest_chain_id", "source_block_height",
   "memo", "evidence", "params"].forEach(function (k) {
    if (t[k] !== undefined) {
      var v = typeof t[k] === "object" ? JSON.stringify(t[k]) : t[k];
      rows.push([k, el("span", v, "mono")]);
    }
  });
  detailCard("Giao dịch " + short(t.tx_hash), rows);
}
async function showAccount(address) {
  var a = await api("/api/account/" + encodeURIComponent(address));
  var card = detailCard("Tài khoản " + short(a.address), [
    ["Địa chỉ", el("span", a.address, "mono")],
    ["Tồn tại", a.exists ? "Có" : "Chưa có (chưa từng nhận tiền)"],
    ["Số dư", a.balance],
    ["Nonce", a.nonce],
    ["Tx đang chờ", a.pending],
    ["Điểm (points)", a.points]
  ]);
  if (a.validator) {
    var v = a.validator;
    card.appendChild(el("h3", "Validator"));
    card.appendChild(fieldList([
      ["Bonded stake", v.bonded_stake],
      ["Trạng thái", v.status],
      ["Pubkey", el("span", v.pubkey, "mono")],
      ["Bond từ epoch", v.bonded_epoch],
      ["Unbonding stake", v.unbonding_stake],
      ["Unbonding xong ở epoch", v.unbonding_complete_epoch]
    ]));
  }
}
async function lookup(kind, value) {
  try {
    if (kind === "block") return await showBlock(value);
    if (kind === "tx") return await showTx(value);
    if (kind === "account") return await showAccount(value);
  } catch (e) {
    showError(e.message);
  }
}
async function search() {
  var q = document.getElementById("q").value.trim();
  if (!q) return;
  try {
    var r = await api("/api/search?q=" + encodeURIComponent(q));
    if (r.type === "block") return await showBlock(String(r.height));
    if (r.type === "tx") return await showTx(r.hash);
    if (r.type === "account") return await showAccount(r.address);
    return showError("Không tìm thấy: nhập số block, hoặc chuỗi 64 ký tự hex (hash / địa chỉ).");
  } catch (e) {
    showError(e.message);
  }
}
var oldestShown = null;
async function loadBlocks(before) {
  var path = "/api/blocks?limit=15" + (before === null ? "" : "&before=" + before);
  var r = await api(path);
  var tbody = document.getElementById("blocks");
  tbody.replaceChildren();
  oldestShown = null;
  r.blocks.forEach(function (b) {
    var tr = el("tr");
    tr.appendChild(el("td", b.height));
    tr.appendChild(el("td", short(b.hash), "mono"));
    tr.appendChild(el("td", short(b.parent_hash), "mono"));
    tr.appendChild(el("td", short(b.state_root), "mono"));
    tr.appendChild(el("td", b.tx_count));
    tr.addEventListener("click", function () { lookup("block", String(b.height)); });
    tbody.appendChild(tr);
    oldestShown = b.height;
  });
  document.getElementById("older").disabled = oldestShown === null || oldestShown === 0;
  document.getElementById("newer").disabled = before === null;
}
async function refresh() {
  var stats = document.getElementById("stats");
  try {
    var s = await api("/api/status");
    stats.replaceChildren();
    [["Height", s.height], ["Chain ID", s.chain_id], ["Epoch", s.epoch],
     ["Bonded stake", s.bonded_stake_total], ["Peers", s.peers],
     ["Block cuối", s.seconds_since_last_block + " giây trước"],
     ["Trạng thái", s.healthy ? "khỏe" : "ĐANG KẸT"]].forEach(function (pair) {
      var span = el("span");
      span.appendChild(el("span", pair[0] + ": ", "muted"));
      var b = el("b", pair[1]);
      if (pair[0] === "Trạng thái" && !s.healthy) b.className = "bad";
      span.appendChild(b);
      stats.appendChild(span);
    });
    var root = el("span");
    root.appendChild(el("span", "State root: ", "muted"));
    root.appendChild(el("span", short(s.state_root), "mono"));
    stats.appendChild(root);
  } catch (e) {
    stats.replaceChildren(el("span", "Không gọi được node: " + e.message, "err"));
  }
  try { await loadBlocks(null); } catch (e) { /* stats line already reports it */ }
}
document.getElementById("go").addEventListener("click", search);
document.getElementById("q").addEventListener("keydown", function (e) {
  if (e.key === "Enter") search();
});
document.getElementById("older").addEventListener("click", function () {
  if (oldestShown !== null) loadBlocks(oldestShown).catch(function (e) { showError(e.message); });
});
document.getElementById("newer").addEventListener("click", function () {
  loadBlocks(null).catch(function (e) { showError(e.message); });
});
refresh();
setInterval(refresh, 15000);
</script>
</body>
</html>
"""


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="SICASH local block explorer (ADR-121)")
    p.add_argument("--bind", default=DEFAULT_BIND,
                   help="bind address (default 127.0.0.1, loopback only)")
    p.add_argument("--port", type=int, default=DEFAULT_PORT)
    p.add_argument("--rpc", default=DEFAULT_RPC,
                   help="query-node RPC host:port (default 127.0.0.1:9450)")
    p.add_argument("--rpc-timeout", type=int, default=RPC_TIMEOUT_SECS,
                   help="seconds to wait for the node RPC (default 10)")
    return p


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    if not is_loopback(args.bind):
        print(f"error: --bind {args.bind} is not loopback; the explorer "
              f"is a local-only tool and refuses non-loopback binds "
              f"(ADR-121)", file=sys.stderr)
        return 2
    try:
        config = Config(args)
    except ValueError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2
    handler = make_handler(config)
    server = ThreadingHTTPServer((args.bind, args.port), handler)
    server.daemon_threads = True
    log(f"explorer listening on http://{args.bind}:{args.port}/ "
        f"rpc={args.rpc} (read-only allowlist, "
        f"{len(ALLOWED_METHODS)} methods)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
