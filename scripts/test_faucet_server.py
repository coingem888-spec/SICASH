#!/usr/bin/env python3
"""Tests for scripts/faucet-server.py (ADR-118).

Stdlib unittest only; no live chain needed. A fake `faucet`
CLI stands in for the real binary: it prints the same
`tx_hash:` / `status:` lines the real CLI prints, fails with
a rate-limit message for addresses listed in FAKE_LIMITED,
and sleeps FAKE_SLEEP seconds when asked (timeout test).

Run:  python3 -m unittest scripts.test_faucet_server -v
  (from the repo root; or python3 -m unittest discover -s scripts
   -p 'test_faucet_server.py')
"""

import http.client
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import ThreadingHTTPServer

import importlib.util

# The server file is `faucet-server.py` (hyphen), so it cannot
# be imported by module name — load it from its file path.
_HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location(
    "faucet_server", os.path.join(_HERE, "faucet-server.py"))
faucet_server = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(faucet_server)

FAKE_CLI = """#!/usr/bin/env python3
import hashlib, json, os, sys, time
sleep = float(os.environ.get("FAKE_SLEEP", "0"))
if sleep:
    time.sleep(sleep)
args = sys.argv[1:]
to = args[args.index("--to") + 1] if "--to" in args else ""
with open(os.environ["FAKE_ARGV_LOG"], "a") as f:
    f.write(json.dumps(args) + "\\n")
limited = os.environ.get("FAKE_LIMITED", "").split(",")
if to in limited and to:
    print("error: faucet rate limit: address %s already received a drip" % to,
          file=sys.stderr)
    sys.exit(1)
print("tx_hash: " + hashlib.sha256(to.encode()).hexdigest())
print("status:  accepted")
print("faucet: dripped 1000 TEST tokens to " + to)
"""

ADDR_A = "a" * 64
ADDR_B = "b" * 64
FAUCET_ADDR = "f" * 64


class _ServerBase(unittest.TestCase):
    ip_limit = 5
    cli_timeout = 5
    fake_sleep = "0"

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name
        self.cli_path = os.path.join(self.dir, "fake-faucet-cli")
        with open(self.cli_path, "w", encoding="utf-8") as f:
            f.write(FAKE_CLI)
        os.chmod(self.cli_path, 0o755)
        self.argv_log = os.path.join(self.dir, "argv.log")
        open(self.argv_log, "w").close()
        env = dict(os.environ)
        env["FAKE_ARGV_LOG"] = self.argv_log
        env["FAKE_LIMITED"] = os.environ.get("FAKE_LIMITED", "")
        env["FAKE_SLEEP"] = self.fake_sleep
        self._old_environ = dict(os.environ)
        os.environ.clear()
        os.environ.update(env)
        args = faucet_server.build_parser().parse_args([
            "--cli", self.cli_path,
            "--datadir", self.dir,
            "--rpc", "127.0.0.1:9443",
            "--faucet-address", FAUCET_ADDR,
            "--chain-id", "6001401926297059338",
            "--ip-limit", str(self.ip_limit),
            "--ip-state", os.path.join(self.dir, "ip-counts.json"),
            "--cli-timeout", str(self.cli_timeout),
        ])
        self.config = faucet_server.Config(args)
        handler = faucet_server.make_handler(self.config)
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        os.environ.clear()
        os.environ.update(self._old_environ)
        self.tmp.cleanup()

    # -- helpers ------------------------------------------------------
    def request(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            resp = conn.getresponse()
            raw = resp.read()
            try:
                parsed = json.loads(raw.decode("utf-8"))
            except ValueError:
                parsed = None
            return resp.status, parsed, raw
        finally:
            conn.close()

    def drip(self, address, extra=None, content_type="application/json"):
        payload = {"address": address}
        if extra:
            payload.update(extra)
        return self.request("POST", "/drip", body=json.dumps(payload),
                            headers={"Content-Type": content_type})


class FaucetServerTests(_ServerBase):
    # -- tests --------------------------------------------------------
    def test_health_returns_ok_and_chain_id(self):
        code, obj, _ = self.request("GET", "/health")
        self.assertEqual(code, 200)
        self.assertTrue(obj["ok"])
        self.assertEqual(obj["chain_id"], 6001401926297059338)
        self.assertEqual(obj["amount"], 1000)

    def test_valid_drip_returns_tx_hash_and_fixed_amount(self):
        code, obj, _ = self.drip(ADDR_A)
        self.assertEqual(code, 200, obj)
        self.assertTrue(obj["ok"])
        self.assertEqual(obj["address"], ADDR_A)
        self.assertEqual(obj["amount"], 1000)
        self.assertEqual(len(obj["tx_hash"]), 64)
        self.assertEqual(obj["status"], "accepted")

    def test_client_amount_is_ignored(self):
        code, obj, _ = self.drip(ADDR_A, extra={"amount": 5})
        self.assertEqual(code, 200, obj)
        self.assertEqual(obj["amount"], 1000)
        with open(self.argv_log, encoding="utf-8") as f:
            argv = json.loads(f.readline())
        self.assertNotIn("--amount", argv)

    def test_invalid_addresses_rejected(self):
        bad = ["", "a" * 63, "a" * 65, "A" * 64, "g" * 64,
               "a" * 63 + " ", "zz" + "a" * 62, "0x" + "a" * 62]
        for addr in bad:
            with self.subTest(address=addr):
                code, obj, _ = self.drip(addr)
                self.assertEqual(code, 400, obj)
                self.assertFalse(obj["ok"])

    def test_missing_address_rejected(self):
        code, obj, _ = self.request(
            "POST", "/drip", body=json.dumps({}),
            headers={"Content-Type": "application/json"})
        self.assertEqual(code, 400)
        self.assertFalse(obj["ok"])

    def test_self_drip_rejected(self):
        code, obj, _ = self.drip(FAUCET_ADDR)
        self.assertEqual(code, 400, obj)
        self.assertIn("itself", obj["error"])

    def test_bad_json_rejected(self):
        code, obj, _ = self.request(
            "POST", "/drip", body="{not json",
            headers={"Content-Type": "application/json"})
        self.assertEqual(code, 400)
        self.assertFalse(obj["ok"])

    def test_non_object_json_rejected(self):
        code, obj, _ = self.request(
            "POST", "/drip", body=json.dumps([ADDR_A]),
            headers={"Content-Type": "application/json"})
        self.assertEqual(code, 400)

    def test_wrong_content_type_rejected(self):
        code, obj, _ = self.drip(ADDR_A, content_type="text/plain")
        self.assertEqual(code, 415, obj)

    def test_oversized_body_rejected(self):
        big = json.dumps({"address": ADDR_A, "pad": "x" * 2048})
        code, obj, _ = self.request(
            "POST", "/drip", body=big,
            headers={"Content-Type": "application/json"})
        self.assertEqual(code, 413, obj)

    def test_unknown_path_404(self):
        code, obj, _ = self.request("GET", "/nope")
        self.assertEqual(code, 404)
        code, obj, _ = self.request(
            "POST", "/nope", body=json.dumps({"address": ADDR_A}),
            headers={"Content-Type": "application/json"})
        self.assertEqual(code, 404)

    def test_per_ip_limit(self):
        # 5 distinct addresses succeed from one IP (127.0.0.1)...
        for i in range(5):
            code, obj, _ = self.drip("%064x" % (0xC0FFEE + i))
            self.assertEqual(code, 200, obj)
        # ...the 6th is refused, and the count persisted to disk.
        code, obj, _ = self.drip(ADDR_B)
        self.assertEqual(code, 429, obj)
        with open(os.path.join(self.dir, "ip-counts.json"), encoding="utf-8") as f:
            counts = json.load(f)
        today = faucet_server.utc_today()
        self.assertEqual(counts[today]["127.0.0.1"], 5)

    def test_duplicate_address_rate_limit_from_cli(self):
        os.environ["FAKE_LIMITED"] = ADDR_A
        code, obj, _ = self.drip(ADDR_A)
        self.assertEqual(code, 429, obj)
        self.assertIn("rate limit", obj["error"].lower())

    def test_failed_drip_does_not_consume_ip_quota(self):
        os.environ["FAKE_LIMITED"] = ADDR_A
        code, _, _ = self.drip(ADDR_A)
        self.assertEqual(code, 429)
        # A different address from the same IP still succeeds:
        # the failed drip did not burn IP quota.
        code, obj, _ = self.drip(ADDR_B)
        self.assertEqual(code, 200, obj)


class TimeoutTestCase(_ServerBase):
    cli_timeout = 1
    fake_sleep = "3"

    def test_cli_timeout_returns_504(self):
        code, obj, _ = self.drip(ADDR_A)
        self.assertEqual(code, 504, obj)
        self.assertFalse(obj["ok"])


if __name__ == "__main__":
    unittest.main()
