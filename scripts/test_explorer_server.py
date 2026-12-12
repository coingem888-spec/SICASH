#!/usr/bin/env python3
"""Tests for scripts/explorer-server.py (ADR-121).

Stdlib unittest only; no live chain needed. A stub HTTP
server stands in for the query node's RPC: it answers the
read-only methods with canned results and records every
method it was asked for, so tests can prove nothing outside
the read allowlist was ever forwarded.

Run:  python3 -m unittest scripts.test_explorer_server -v
  (from the repo root; or python3 -m unittest discover -s scripts
   -p 'test_explorer_server.py')
"""

import http.client
import importlib.util
import json
import os
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# The server file is `explorer-server.py` (hyphen), so it
# cannot be imported by module name — load it from its path.
_HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location(
    "explorer_server", os.path.join(_HERE, "explorer-server.py"))
explorer_server = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(explorer_server)

TX_HASH = "a" * 64
BLOCK_HASH = "b" * 64
ADDRESS = "c" * 64          # exists, and is a bonded validator
PLAIN_ADDRESS = "9" * 64    # exists, not a validator
UNKNOWN_HASH = "0" * 64     # nothing: no tx, no block, no account
TIP_HEIGHT = 25


def make_rpc_handler(state):
    """Stub query-node RPC. `state["methods"]` records every
    method name the stub was asked for."""

    class RpcHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length") or "0")
            req = json.loads(self.rfile.read(length).decode("utf-8"))
            method = req.get("method")
            params = req.get("params") or {}
            state["methods"].append(method)
            reply = self._dispatch(method, params)
            body = json.dumps(reply).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _dispatch(self, method, params):
            if method == "health":
                return {"ok": True, "result": {
                    "chain_id": 6001401926297059338,
                    "height": TIP_HEIGHT,
                    "state_root": "d" * 64,
                    "epoch": 4, "peers": 3, "mempool_txs": 0,
                    "uptime_secs": 60, "seconds_since_last_block": 5,
                    "healthy": True, "node_id": "stub",
                    "listen_addr": "127.0.0.1:9337",
                }}
            if method == "node_status":
                return {"ok": True, "result": {
                    "chain_id": 6001401926297059338,
                    "height": TIP_HEIGHT,
                    "state_root": "d" * 64,
                    "epoch": 4, "bonded_stake_total": "40430",
                    "peers": 3,
                }}
            if method == "get_block":
                height = params.get("height")
                if height is None and params.get("hash") == BLOCK_HASH:
                    height = 7
                if height is None or height > TIP_HEIGHT:
                    return {"ok": True, "result": {"found": False}}
                return {"ok": True, "result": {
                    "found": True, "height": height,
                    "hash": BLOCK_HASH if height == 7 else "e" * 64,
                    "prev_hash": "f" * 64, "state_root": "d" * 64,
                    "tx_root": "1" * 64, "timestamp": 1765500000 + height,
                    "proposer": ADDRESS, "tx_count": 1,
                    "tx_hashes": [TX_HASH],
                }}
            if method == "get_tx":
                if params.get("hash") == TX_HASH:
                    return {"ok": True, "result": {
                        "found": True, "status": "finalized",
                        "tx_hash": TX_HASH, "sender": ADDRESS,
                        "nonce": 0, "memo": "", "kind": "transfer",
                        "recipient": "2" * 64, "amount": "1000",
                        "block_height": 7, "block_hash": BLOCK_HASH,
                        "tx_index": 0,
                    }}
                return {"ok": True, "result": {
                    "found": False, "status": "not_found",
                    "tx_hash": params.get("hash"),
                }}
            if method == "get_account":
                address = params.get("address")
                return {"ok": True, "result": {
                    "address": address,
                    "exists": address in (ADDRESS, PLAIN_ADDRESS),
                    "balance": "12345", "nonce": 3, "pending": 0,
                    "next_nonce": 3, "points": 0,
                }}
            if method == "get_validator":
                if params.get("address") == ADDRESS:
                    return {"ok": True, "result": {
                        "address": ADDRESS, "pubkey": "3" * 64,
                        "bonded_stake": "7775",
                        "unbonding_stake": "0",
                        "unbonding_complete_epoch": None,
                        "bonded_epoch": 0, "status": "bonded",
                    }}
                return {"ok": False,
                        "error": f"unknown validator {params.get('address')}"}
            return {"ok": False, "error": f"unknown method '{method}'"}

    return RpcHandler


class ExplorerTestCase(unittest.TestCase):
    def setUp(self):
        self.state = {"methods": []}
        self.rpc_server = ThreadingHTTPServer(
            ("127.0.0.1", 0), make_rpc_handler(self.state))
        self.rpc_server.daemon_threads = True
        threading.Thread(target=self.rpc_server.serve_forever,
                         daemon=True).start()
        rpc_port = self.rpc_server.server_address[1]
        args = explorer_server.build_parser().parse_args(
            ["--rpc", f"127.0.0.1:{rpc_port}", "--port", "0"])
        config = explorer_server.Config(args)
        self.explorer = ThreadingHTTPServer(
            ("127.0.0.1", 0), explorer_server.make_handler(config))
        self.explorer.daemon_threads = True
        threading.Thread(target=self.explorer.serve_forever,
                         daemon=True).start()
        self.port = self.explorer.server_address[1]

    def tearDown(self):
        self.explorer.shutdown()
        self.explorer.server_close()
        self.rpc_server.shutdown()
        self.rpc_server.server_close()

    def get(self, path):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request("GET", path)
            resp = conn.getresponse()
            raw = resp.read().decode("utf-8")
            try:
                return resp.status, json.loads(raw)
            except ValueError:
                return resp.status, raw
        finally:
            conn.close()

    def request(self, method, path, body=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request(method, path, body=body)
            resp = conn.getresponse()
            return resp.status, resp.read().decode("utf-8")
        finally:
            conn.close()

    # -- status / blocks -------------------------------------------
    def test_status_merges_health_and_node_status(self):
        code, body = self.get("/api/status")
        self.assertEqual(code, 200)
        self.assertEqual(body["chain_id"], 6001401926297059338)
        self.assertEqual(body["height"], TIP_HEIGHT)
        self.assertEqual(body["state_root"], "d" * 64)
        self.assertEqual(body["peers"], 3)
        self.assertTrue(body["healthy"])
        self.assertEqual(body["seconds_since_last_block"], 5)
        self.assertEqual(body["bonded_stake_total"], 40430)
        self.assertEqual(body["epoch"], 4)

    def test_blocks_newest_first(self):
        code, body = self.get("/api/blocks?limit=5")
        self.assertEqual(code, 200)
        heights = [b["height"] for b in body["blocks"]]
        self.assertEqual(heights, [25, 24, 23, 22, 21])
        first = body["blocks"][0]
        self.assertEqual(
            set(first), {"height", "hash", "parent_hash",
                         "state_root", "tx_count"})
        self.assertEqual(first["parent_hash"], "f" * 64)

    def test_blocks_before_pages_older(self):
        code, body = self.get("/api/blocks?limit=5&before=21")
        self.assertEqual(code, 200)
        self.assertEqual([b["height"] for b in body["blocks"]],
                         [20, 19, 18, 17, 16])
        code, body = self.get("/api/blocks?limit=5&before=0")
        self.assertEqual(code, 200)
        self.assertEqual(body["blocks"], [])

    def test_blocks_limit_validation(self):
        for path in ("/api/blocks?limit=0", "/api/blocks?limit=100000",
                     "/api/blocks?limit=abc", "/api/blocks?limit=-3",
                     "/api/blocks?before=-1", "/api/blocks?before=xyz"):
            code, body = self.get(path)
            self.assertEqual(code, 400, path)
            self.assertIn("error", body)
        # Server still alive after the bad input.
        code, _ = self.get("/api/status")
        self.assertEqual(code, 200)

    # -- block ------------------------------------------------------
    def test_block_by_height_includes_txs(self):
        code, body = self.get("/api/block/7")
        self.assertEqual(code, 200)
        self.assertEqual(body["height"], 7)
        self.assertEqual(body["hash"], BLOCK_HASH)
        self.assertEqual(body["parent_hash"], "f" * 64)
        self.assertEqual(body["proposer"], ADDRESS)
        self.assertEqual(len(body["txs"]), 1)
        tx = body["txs"][0]
        self.assertEqual(tx["hash"], TX_HASH)
        self.assertEqual(tx["kind"], "transfer")
        self.assertEqual(tx["sender"], ADDRESS)
        self.assertEqual(tx["nonce"], 0)
        self.assertEqual(tx["amount"], "1000")
        self.assertNotIn("found", tx)
        self.assertNotIn("status", tx)

    def test_block_by_hash(self):
        code, body = self.get(f"/api/block/{BLOCK_HASH}")
        self.assertEqual(code, 200)
        self.assertEqual(body["height"], 7)

    def test_block_absent_is_404_json(self):
        code, body = self.get("/api/block/9999")
        self.assertEqual(code, 404)
        self.assertIn("error", body)

    def test_block_bad_ref_is_400(self):
        for path in ("/api/block/-1", "/api/block/xyz",
                     "/api/block/99999999999999999999999",
                     "/api/block/" + "g" * 64):
            code, body = self.get(path)
            self.assertEqual(code, 400, path)
            self.assertIn("error", body)

    # -- tx ---------------------------------------------------------
    def test_tx_found_mirrors_get_tx(self):
        code, body = self.get(f"/api/tx/{TX_HASH}")
        self.assertEqual(code, 200)
        self.assertTrue(body["found"])
        self.assertEqual(body["status"], "finalized")
        self.assertEqual(body["kind"], "transfer")
        self.assertEqual(body["block_height"], 7)
        self.assertEqual(body["amount"], "1000")

    def test_tx_unknown_is_200_found_false(self):
        code, body = self.get(f"/api/tx/{UNKNOWN_HASH}")
        self.assertEqual(code, 200)
        self.assertFalse(body["found"])
        self.assertEqual(body["status"], "not_found")

    def test_tx_malformed_is_400(self):
        for path in ("/api/tx/xyz", "/api/tx/" + "a" * 63,
                     "/api/tx/" + "z" * 64):
            code, body = self.get(path)
            self.assertEqual(code, 400, path)
            self.assertIn("error", body)

    # -- account ----------------------------------------------------
    def test_account_merges_validator(self):
        code, body = self.get(f"/api/account/{ADDRESS}")
        self.assertEqual(code, 200)
        self.assertTrue(body["exists"])
        self.assertEqual(body["balance"], "12345")
        self.assertEqual(body["nonce"], 3)
        self.assertTrue(body["is_validator"])
        self.assertEqual(body["validator"]["bonded_stake"], "7775")
        self.assertEqual(body["validator"]["status"], "bonded")

    def test_account_without_validator(self):
        code, body = self.get(f"/api/account/{PLAIN_ADDRESS}")
        self.assertEqual(code, 200)
        self.assertTrue(body["exists"])
        self.assertFalse(body["is_validator"])
        self.assertIsNone(body["validator"])

    def test_account_malformed_is_400(self):
        code, body = self.get("/api/account/nope")
        self.assertEqual(code, 400)
        self.assertIn("error", body)

    # -- search -----------------------------------------------------
    def test_search_height(self):
        code, body = self.get("/api/search?q=7")
        self.assertEqual(code, 200)
        self.assertEqual(body["type"], "block")
        self.assertEqual(body["height"], 7)
        self.assertEqual(body["hash"], BLOCK_HASH)

    def test_search_height_beyond_tip(self):
        code, body = self.get("/api/search?q=9999")
        self.assertEqual(code, 200)
        self.assertEqual(body["type"], "not_found")

    def test_search_tx_hash(self):
        code, body = self.get(f"/api/search?q={TX_HASH}")
        self.assertEqual(code, 200)
        self.assertEqual(body["type"], "tx")
        self.assertEqual(body["hash"], TX_HASH)
        self.assertEqual(body["kind"], "transfer")
        self.assertEqual(body["block_height"], 7)

    def test_search_block_hash(self):
        code, body = self.get(f"/api/search?q={BLOCK_HASH}")
        self.assertEqual(code, 200)
        self.assertEqual(body["type"], "block")
        self.assertEqual(body["height"], 7)

    def test_search_account(self):
        code, body = self.get(f"/api/search?q={PLAIN_ADDRESS}")
        self.assertEqual(code, 200)
        self.assertEqual(body["type"], "account")
        self.assertEqual(body["address"], PLAIN_ADDRESS)

    def test_search_garbage_and_unknown(self):
        for q in ("hello", UNKNOWN_HASH, "123abc"):
            code, body = self.get(f"/api/search?q={q}")
            self.assertEqual(code, 200, q)
            self.assertEqual(body["type"], "not_found", q)

    def test_search_missing_q_is_400(self):
        code, body = self.get("/api/search")
        self.assertEqual(code, 400)
        self.assertIn("error", body)

    # -- safety -----------------------------------------------------
    def test_post_is_405_and_never_forwarded(self):
        code, _ = self.request(
            "POST", "/api/rpc",
            body=json.dumps({"method": "submit_tx", "params": {}}))
        self.assertEqual(code, 405)
        code, _ = self.request("POST", "/api/status")
        self.assertEqual(code, 405)
        self.assertNotIn("submit_tx", self.state["methods"])

    def test_only_allowlisted_methods_reach_the_node(self):
        self.get("/api/status")
        self.get("/api/blocks?limit=3")
        self.get("/api/block/7")
        self.get(f"/api/tx/{TX_HASH}")
        self.get(f"/api/account/{ADDRESS}")
        self.get(f"/api/search?q={TX_HASH}")
        self.assertTrue(self.state["methods"])
        self.assertLessEqual(set(self.state["methods"]),
                             explorer_server.ALLOWED_METHODS)

    def test_node_down_is_502_not_a_crash(self):
        self.rpc_server.shutdown()
        self.rpc_server.server_close()
        code, body = self.get("/api/status")
        self.assertEqual(code, 502)
        self.assertIn("error", body)
        # The HTML page still serves with the node down.
        code, _ = self.get("/")
        self.assertEqual(code, 200)

    def test_index_html_uses_only_same_origin_api(self):
        code, body = self.get("/")
        self.assertEqual(code, 200)
        for path in ("/api/status", "/api/blocks", "/api/block/",
                     "/api/tx/", "/api/account/", "/api/search"):
            self.assertIn(path, body)
        self.assertNotIn('src="http', body)
        self.assertNotIn('href="http', body)
        self.assertNotIn("innerHTML", body)

    def test_unknown_path_is_404_json(self):
        code, body = self.get("/api/nope")
        self.assertEqual(code, 404)
        self.assertIn("error", body)


class BindGuardTestCase(unittest.TestCase):
    def test_non_loopback_bind_refused(self):
        self.assertEqual(
            explorer_server.main(["--bind", "0.0.0.0", "--port", "0"]), 2)

    def test_bad_rpc_arg_refused(self):
        self.assertEqual(
            explorer_server.main(["--rpc", "no-port-here"]), 2)


if __name__ == "__main__":
    unittest.main()
