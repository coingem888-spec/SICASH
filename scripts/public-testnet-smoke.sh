#!/usr/bin/env bash
# SICASH public-testnet smoke test (Phase 9).
#
# Exercises the documented join path exactly as an outsider
# would follow it (docs/testnet/JOIN.md), on localhost:
#   1. init two nodes with the PUBLIC testnet chain id
#      (node 0 also generates a faucet keypair);
#   2. generate the launch genesis with
#      scripts/make-public-genesis.sh (real validator pubkeys
#      + the real faucet address);
#   3. run both nodes; node 1 joins via node 0 as bootstrap;
#   4. both finalize and agree on the state root;
#   5. the faucet drips TEST tokens to node 1's agent and the
#      balance settles on-chain;
#   6. the health endpoint reports healthy on both nodes.
#
# Usage: scripts/public-testnet-smoke.sh [--keep]
# Exit 0 on PASS, 1 on FAIL. No network beyond localhost,
# no spend, nothing public is opened.
#
# This script intentionally does NOT reuse the local-testnet
# genesis: the point is to prove the public-testnet chain id,
# the genesis generator, and the faucet command work together.

set -u
KEEP=0
if [ "${1:-}" = "--keep" ]; then KEEP=1; fi

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/sicash-node"
WORK="/tmp/sicash-public-smoke-$$"
CHAIN_ID_DEC="6001401926297059330"
BASE_PORT=9433
BASE_RPC_PORT=9543
STAKE=100

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

note "building sicash-node"
(cd "$ROOT" && cargo build --bin sicash-node -q) || fail "cargo build failed"

mkdir -p "$WORK" || fail "cannot create $WORK"
ALL_PIDS="$WORK/all.pids"
: > "$ALL_PIDS"
cleanup_pids() {
    if [ -f "$ALL_PIDS" ]; then
        while read -r p; do kill "$p" 2>/dev/null; done < "$ALL_PIDS"
        sleep 1
        while read -r p; do kill -9 "$p" 2>/dev/null; done < "$ALL_PIDS"
    fi
}
trap cleanup_pids EXIT

# --- init: node 0 is the faucet operator too ----------------------
note "initializing 2 nodes with the public-testnet chain id"
"$BIN" init --datadir "$WORK/node0" --chain-id "$CHAIN_ID_DEC" --faucet > "$WORK/init0.log" 2>&1 \
    || fail "init node0 failed (see $WORK/init0.log)"
"$BIN" init --datadir "$WORK/node1" --chain-id "$CHAIN_ID_DEC" > "$WORK/init1.log" 2>&1 \
    || fail "init node1 failed (see $WORK/init1.log)"
grep -q "chain_id:  $CHAIN_ID_DEC" "$WORK/init0.log" || fail "init0 did not record the public chain id"
grep -q "faucet address:" "$WORK/init0.log" || fail "init0 --faucet printed no faucet address"

# --- generate the launch genesis from the real keys --------------
addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}
PUB0="$(tr -d '\n' < "$WORK/node0/node_key.pub")"
PUB1="$(tr -d '\n' < "$WORK/node1/node_key.pub")"
FAUCET_PUB="$(tr -d '\n' < "$WORK/node0/faucet_key.pub")"
FAUCET_ADDR="$(addr_of_pub "$FAUCET_PUB")"
note "generating the public-testnet genesis"
bash "$ROOT/scripts/make-public-genesis.sh" \
    --validator "$PUB0:$STAKE" --validator "$PUB1:$STAKE" \
    --faucet "$FAUCET_ADDR" --out "$WORK/genesis.txt" > "$WORK/genesis.log" 2>&1 \
    || fail "make-public-genesis.sh failed (see $WORK/genesis.log)"
grep -q "chain_id = $CHAIN_ID_DEC" "$WORK/genesis.txt" || fail "generated genesis has the wrong chain id"
grep -q "fund $FAUCET_ADDR 1000000" "$WORK/genesis.txt" || fail "generated genesis does not fund the faucet"
cp "$WORK/genesis.txt" "$WORK/node0/genesis.txt"
cp "$WORK/genesis.txt" "$WORK/node1/genesis.txt"
# The nodes were initialised before the genesis existed; fix
# their listen ports (default 9333 -> 9433/9434).
sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$BASE_PORT\"/" "$WORK/node0/config.toml"
sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$((BASE_PORT + 1))\"/" "$WORK/node1/config.toml"

# --- helpers -------------------------------------------------------
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
}
rpc() { # rpc <port> <method> <params-json>
    python3 - "$1" "$2" "$3" <<'PYEOF'
import json, sys, urllib.request
port, method, params = sys.argv[1], sys.argv[2], sys.argv[3]
body = json.dumps({"method": method, "params": json.loads(params)}).encode()
req = urllib.request.Request(f"http://127.0.0.1:{port}/", data=body, headers={"Content-Type": "application/json"})
try:
    with urllib.request.urlopen(req, timeout=10) as r:
        print(r.read().decode())
except Exception as e:
    print(json.dumps({"ok": False, "error": str(e)}))
PYEOF
}
wait_height() {
    local target="$1"; shift
    local timeout="$1"; shift
    local deadline=$((SECONDS + timeout))
    while [ "$SECONDS" -lt "$deadline" ]; do
        local ok=1
        for n in "$@"; do
            h="$(status_height "$n")"
            if [ "$h" -lt "$target" ] 2>/dev/null; then ok=0; break; fi
        done
        [ "$ok" = 1 ] && return 0
        sleep 1
    done
    return 1
}

# --- run: node 1 joins via node 0 as bootstrap --------------------
# No --until-height: the nodes must stay up for the faucet drip
# and the health checks below (with --until-height they would
# exit ~100 ms after height 8, before the faucet runs — the
# same race the local-testnet script hit in Phase 3).
note "starting node 0 (bootstrap) and node 1 (joiner)"
"$BIN" run --datadir "$WORK/node0" --run-secs 180 --rpc-addr 127.0.0.1:"$BASE_RPC_PORT" >> "$WORK/node0.log" 2>&1 &
echo $! >> "$ALL_PIDS"
"$BIN" run --datadir "$WORK/node1" --run-secs 180 --rpc-addr 127.0.0.1:"$((BASE_RPC_PORT + 1))" --bootstrap 127.0.0.1:"$BASE_PORT" >> "$WORK/node1.log" 2>&1 &
echo $! >> "$ALL_PIDS"
wait_height 8 120 0 1 || fail "nodes did not reach height 8 (logs in $WORK)"
R0="$(status_root 0)"; R1="$(status_root 1)"
[ "$R0" = "$R1" ] || fail "state root mismatch: node0=$R0 node1=$R1"
note "both nodes finalized to height 8, state root agrees: $R0"

# --- health endpoint on both nodes --------------------------------
for n in 0 1; do
    H="$(rpc "$((BASE_RPC_PORT + n))" health "{}")"
    echo "$H" | grep -q '"healthy":true' || fail "node$n health is not healthy: $H"
    echo "$H" | grep -q "\"chain_id\":$CHAIN_ID_DEC" || fail "node$n health reports the wrong chain id: $H"
done
note "health endpoint reports healthy on both nodes (public chain id)"

# --- faucet drip to node 1's agent --------------------------------
AGENT1_PUB="$(tr -d '\n' < "$WORK/node1/agent_key.pub")"
AGENT1_ADDR="$(addr_of_pub "$AGENT1_PUB")"
BAL_BEFORE="$(rpc "$((BASE_RPC_PORT + 1))" get_account "{\"address\":\"$AGENT1_ADDR\"}" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['result']['balance'] if d.get('ok') else -1)")"
# The agent account is not funded in this genesis, so the faucet
# drip must create its first balance: the transfer itself funds
# it (a transfer to an unknown address creates the account).
"$BIN" faucet --datadir "$WORK/node0" --rpc 127.0.0.1:"$BASE_RPC_PORT" --to "$AGENT1_ADDR" --amount 1000 > "$WORK/faucet.log" 2>&1 \
    || fail "faucet drip failed (see $WORK/faucet.log)"
grep -q "tx_hash" "$WORK/faucet.log" || fail "faucet printed no tx_hash"
grep -q "faucet-state.txt" "$WORK/faucet.log" || true # state file lives in the datadir
[ -f "$WORK/node0/faucet-state.txt" ] || fail "faucet did not write faucet-state.txt"
grep -q "drip $AGENT1_ADDR " "$WORK/node0/faucet-state.txt" || fail "faucet state has no drip record"
# A second drip to the same address inside the cooldown must fail.
if "$BIN" faucet --datadir "$WORK/node0" --rpc 127.0.0.1:"$BASE_RPC_PORT" --to "$AGENT1_ADDR" --amount 100 > "$WORK/faucet2.log" 2>&1; then
    fail "second faucet drip inside the cooldown succeeded (it must be refused)"
fi
grep -q "rate limit" "$WORK/faucet2.log" || fail "second drip failed without naming the rate limit"
deadline=$((SECONDS + 60))
BAL_AFTER=-1
while [ "$SECONDS" -lt "$deadline" ]; do
    BAL_AFTER="$(rpc "$((BASE_RPC_PORT + 1))" get_account "{\"address\":\"$AGENT1_ADDR\"}" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['result']['balance'] if d.get('ok') else -1)")"
    [ "$BAL_AFTER" = "1000" ] 2>/dev/null && break
    sleep 2
done
[ "$BAL_AFTER" = "1000" ] 2>/dev/null || fail "agent1 balance did not become 1000 after the drip (got $BAL_AFTER, was $BAL_BEFORE)"
note "faucet drip settled: agent1 balance $BAL_BEFORE -> $BAL_AFTER; cooldown enforced on the second drip"

# --- stop, verify clean exit --------------------------------------
sleep 2
cleanup_pids
sleep 1
for n in 0 1; do
    if pgrep -f "sicash-node run --datadir $WORK/node$n" >/dev/null 2>&1; then
        fail "node$n still running after cleanup"
    fi
done

echo "PUBLIC TESTNET SMOKE PASS: 2 nodes on chain $CHAIN_ID_DEC, heights to 8, state root agrees, health healthy, faucet dripped 1000 TEST and enforced the cooldown"
if [ "$KEEP" = 0 ]; then
    trap - EXIT
    cleanup_pids
    rm -rf "$WORK"
fi
exit 0
