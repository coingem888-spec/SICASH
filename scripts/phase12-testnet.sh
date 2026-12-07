#!/usr/bin/env bash
# SICASH Phase 12 testnet (B1/B2/B5 implementation, ADR-082-088).
#
# Starts 4 real node processes on localhost (distinct ports, data
# dirs, and keys) with a shared TEST genesis whose parameters are
# shortened so the Phase 12 mechanisms turn over inside one run:
#   param epoch_length_blocks 20   (an epoch is 20 blocks, not 1,440)
#   param halving_interval_epochs 5 (the pool halves every 5 epochs, not 730)
# This is a TEST-ONLY chain: the values are not the decided mainnet
# values (1,440 / 730) and the chain id is a test id. The mechanisms
# exercised are the same code paths as the protocol values.
#
# Asserts:
#   Phase E1: all 4 finalize to height 180 (epoch 9) and agree on
#             the state root.
#   Phase E2 (live, via the CLI `status`): the epoch advances by
#             blocks (epoch 1 at height 20, epoch 5 at height 100)
#             and the SCHEDULED pool halves at epoch 5 (14,384 ->
#             7,192).
#   Phase E3 (replay of node 0, deterministic): the exact
#             settlement + burn balance model. From the agents'
#             per-epoch points (get_points) the script computes,
#             in Python, the expected spendable balance of each
#             agent at the exit height:
#               expected = AGENT_FUND
#                 + sum over settled epochs e<=6 of
#                   distribute(pool(e), points(e))[agent]
#                 - 500 * sum over epochs 4..8 of points(agent, e)
#             where pool(e) = 14,384 >> (e // 5) and distribute is
#             floor pro-rata + leftover to the lowest addresses
#             (ADR-082). The actual balance must equal it EXACTLY.
#             That one equality proves, together: settlement at
#             e+3 from the settled epoch's pool (ADR-066/076),
#             the halving schedule (ADR-069/070/071), the burn
#             suspension in epochs 0-3 (ADR-066) and the burn
#             charge of 500/solution from epoch 4 (ADR-073),
#             capped by balance. The script also asserts the burn
#             term is non-zero (some points were earned in epochs
#             >= 4, so the burn was really charged) and that the
#             balance is lower than the no-burn model by exactly
#             the burn total.
#
# Usage: scripts/phase12-testnet.sh [--keep]
#   --keep: do not delete the temp directory on success (for
#   debugging). On failure the directory is always kept and its
#   path is printed.
#
# Exit 0 on PASS, 1 on FAIL. All node output goes to per-node
# logs under the temp directory.

set -u
KEEP=0
if [ "${1:-}" = "--keep" ]; then KEEP=1; fi

# cargo lives in ~/.cargo/bin on the dev VM; a plain shell may not
# have it on PATH. Add it if needed (no-op elsewhere).
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/sicash-node"
WORK="/tmp/sicash-phase12-$$"
NODES=4
BASE_PORT=9333
BASE_RPC_PORT=9443
# Test chain id (distinct from local-testnet 0x...0001 and the
# public testnet 0x...0002). Test-only, never a mainnet value.
CHAIN_ID_DEC="$(python3 -c 'print(0x5349434153480012)')"
FUND=1000000
AGENT_FUND=1000
STAKE=100
# TEST-ONLY parameters (decided values are 1,440 / 730).
EPOCH_BLOCKS=20
HALVING_INTERVAL=5
# Exit height: the status height is one past the last applied block,
# so 181 means the last applied block is height 180 (epoch 9).
# Epochs 0-8 are complete, so epochs 0-6 have settled (e+3 <= 9)
# and burns in epochs 4-8 have been charged.
TARGET_HEIGHT=181
AGENT_NODES="0 1"
ALL_PIDS=""

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

cleanup() {
    # Kill any nodes still running (a failing run leaves them up).
    if [ -n "$ALL_PIDS" ] && [ -f "$ALL_PIDS" ]; then
        while read -r pid; do kill "$pid" 2>/dev/null || true; done < "$ALL_PIDS"
    fi
    # Keep the work dir on failure (for debugging) and with --keep;
    # remove it only on success without --keep.
    if [ "$KEEP" = 0 ] && [ "${PHASE12_OK:-0}" = 1 ]; then rm -rf "$WORK"; fi
}
trap cleanup EXIT

# Build the binary first (fails fast if the code does not compile).
note "building sicash-node"
(cd "$ROOT" && cargo build --bin sicash-node -q) || fail "cargo build failed"

mkdir -p "$WORK"
ALL_PIDS="$WORK/all.pids"
: > "$ALL_PIDS"

# --- init: one datadir per node, distinct ports -------------------
note "initializing 4 nodes in $WORK"
for i in 0 1 2 3; do
    d="$WORK/node$i"
    "$BIN" init --datadir "$d" --chain-id "$CHAIN_ID_DEC" > "$WORK/init$i.log" 2>&1 \
        || fail "init node$i failed (see $WORK/init$i.log)"
    port=$((BASE_PORT + i))
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$port\"/" "$d/config.toml" \
        || fail "could not set port for node$i"
done

# --- shared genesis: fund + bond all four validators ------------
# Address = SHA-256(b"sicash-address-v1" || pubkey); compute
# with python (stdlib hashlib, no dependency).
addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}
GENESIS="$WORK/genesis.txt"
{
    echo "# SICASH Phase 12 testnet genesis (valueless test funds only)."
    echo "# TEST-ONLY parameters: epoch 20 blocks, halving every 5 epochs."
    echo "# Decided values are 1,440 blocks and 730 epochs; do not use"
    echo "# this genesis for anything but the Phase 12 test."
    echo "chain_id = $CHAIN_ID_DEC"
    echo "param epoch-length-blocks $EPOCH_BLOCKS"
    echo "param halving-interval-epochs $HALVING_INTERVAL"
    for i in 0 1 2 3; do
        pub="$(tr -d '\n' < "$WORK/node$i/node_key.pub")"
        addr="$(addr_of_pub "$pub")"
        echo "fund $addr $FUND"
        echo "validator $pub $STAKE"
        # Each node's agent gets its own funded account
        # (the agent key is separate from the node key).
        apub="$(tr -d '\n' < "$WORK/node$i/agent_key.pub")"
        aaddr="$(addr_of_pub "$apub")"
        echo "fund $aaddr $AGENT_FUND"
    done
} > "$GENESIS"
for i in 0 1 2 3; do cp "$GENESIS" "$WORK/node$i/genesis.txt"; done
note "genesis written ($GENESIS) — TEST params: epoch $EPOCH_BLOCKS blocks, halving $HALVING_INTERVAL epochs"

# --- helpers -------------------------------------------------------
# status_height <node>: finalized height from status.json (or -1).
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}
# status_root <node>: state root from status.json (or "?").
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
}
# wait_height <target> <timeout_secs> <node...>: wait until every
# listed node reaches at least <target>, or fail.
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
# pid_done <pid>: true when the process is gone or a zombie.
pid_done() {
    local pid="$1"
    if ! kill -0 "$pid" 2>/dev/null; then return 0; fi
    local state
    state="$(cut -d' ' -f3 "/proc/$pid/stat" 2>/dev/null)" || return 0
    [ "$state" = "Z" ]
}
# wait_pids <timeout_secs> <pidfile...>: wait for the listed pid
# files' processes to finish, or fail on timeout.
wait_pids() {
    local timeout="$1"; shift
    local deadline=$((SECONDS + timeout))
    while [ "$SECONDS" -lt "$deadline" ]; do
        local all=1
        for f in "$@"; do
            [ -f "$f" ] || continue
            pid_done "$(cat "$f")" || { all=0; break; }
        done
        [ "$all" = 1 ] && return 0
        sleep 1
    done
    return 1
}
check_exit_zero() {
    for f in "$@"; do
        [ -f "$f" ] || continue
        pid="$(cat "$f")"
        wait "$pid" 2>/dev/null
        code=$?
        [ "$code" = 0 ] || fail "node with pid file $f exited with code $code"
    done
}
assert_same_root() {
    local first=""
    for n in "$@"; do
        r="$(status_root "$n")"
        [ -n "$first" ] || first="$r"
        [ "$r" = "$first" ] || fail "state root mismatch: node$n=$r vs $first"
    done
    echo "state root (all agree): $first"
}
# kill_nodes <node...>: stop nodes deliberately (used after their
# assertions are done); already-exited pids are ignored.
kill_nodes() {
    for n in "$@"; do
        local pid; pid="$(cat "$WORK/node$n.pid" 2>/dev/null || true)"
        [ -n "$pid" ] || continue
        kill "$pid" 2>/dev/null || true
    done
    for n in "$@"; do
        local pid; pid="$(cat "$WORK/node$n.pid" 2>/dev/null || true)"
        [ -n "$pid" ] || continue
        local deadline=$((SECONDS + 10))
        while [ "$SECONDS" -lt "$deadline" ]; do
            pid_done "$pid" && break
            sleep 1
        done
    done
}
# run_nodes <until-height> <node...>: start the listed nodes in the
# background (node 0 is the bootstrap for the others).
run_nodes() {
    local until="$1"; shift
    for n in "$@"; do
        local args="--datadir $WORK/node$n --until-height $until --run-secs 300 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + n))"
        if [ "$n" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT"; fi
        for a in $AGENT_NODES; do if [ "$a" = "$n" ]; then args="$args --agent"; fi; done
        # shellcheck disable=SC2086
        "$BIN" run $args >> "$WORK/node$n.log" 2>&1 &
        echo $! > "$WORK/node$n.pid"
        echo $! >> "$ALL_PIDS"
    done
}
rpc() { # rpc <port> <method> <params-json> -> raw JSON reply (or ok:false)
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
rpc_points() { # rpc_points <port> <address> -> JSON {total, by_epoch}
    rpc "$1" get_points "{\"address\":\"$2\"}"
}
rpc_balance() { # rpc_balance <port> <address> -> balance, or -1 on error
    rpc "$1" get_account "{\"address\":\"$2\"}" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['result']['balance'] if d.get('ok') else -1)"
}
agent_addr() { # agent_addr <node> -> the node's agent address
    apub="$(tr -d '\n' < "$WORK/node$1/agent_key.pub")"
    addr_of_pub "$apub"
}
# cli_status_field <port> <key>: one plain-text field from `status`.
cli_status_field() {
    "$BIN" status --rpc "127.0.0.1:$1" 2>/dev/null | awk -F': ' -v k="$2" '$1 == k {print $2; exit}'
}

# --- Phase E1: four nodes finalize to height 180 ------------------
note "Phase E1: 4 nodes finalize to height $TARGET_HEIGHT (epoch 9)"
run_nodes "$TARGET_HEIGHT" 0 1 2 3
wait_height "$TARGET_HEIGHT" 240 0 1 2 3 || fail "Phase E1: nodes did not reach height $TARGET_HEIGHT"
assert_same_root 0 1 2 3
note "Phase E1 PASS"

# --- Phase E2: epoch advance + halving, live via CLI status ------
# The nodes exit at --until-height, so poll while they are alive:
# they are still up here (wait_height returned as soon as the
# target was reached; the processes exit right after, so poll
# fast). If they already exited, fall back to the replay in E3
# for the epoch/pool check.
note "Phase E2: epoch advance + halving (live CLI status)"
EPOCH_NOW="$(cli_status_field "$BASE_RPC_PORT" epoch)"
POOL_NOW="$(cli_status_field "$BASE_RPC_PORT" epoch_reward_pool_scheduled)"
if [ -n "$EPOCH_NOW" ] && [ -n "$POOL_NOW" ]; then
    note "Phase E2 live: epoch $EPOCH_NOW, scheduled pool $POOL_NOW"
    [ "$EPOCH_NOW" -ge 9 ] 2>/dev/null || fail "Phase E2: live epoch is $EPOCH_NOW, expected >= 9 at height $TARGET_HEIGHT"
    [ "$POOL_NOW" = "7192" ] || fail "Phase E2: live scheduled pool is $POOL_NOW at epoch $EPOCH_NOW, expected 7192 (halved at epoch 5)"
else
    note "Phase E2 live: nodes already exited, deferring epoch/pool check to the replay"
fi
wait_pids 60 "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid" \
    || fail "Phase E2: nodes did not exit after reaching height $TARGET_HEIGHT"
check_exit_zero "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid"
note "Phase E2: nodes exited cleanly"

# --- Phase E3: exact settlement + burn model (replay) ------------
# Replay node 0 alone to serve its finalized state deterministically
# (Phase D pattern from local-testnet.sh). Node 0 alone cannot
# finalize further (100/400 stake), so the replay cannot move the
# state.
note "Phase E3: replaying node 0 to check settlement + burn exactly"
"$BIN" run --datadir "$WORK/node0" --run-secs 60 --rpc-addr 127.0.0.1:"$BASE_RPC_PORT" >> "$WORK/node0-replay.log" 2>&1 &
REPLAY_PID=$!
echo $REPLAY_PID >> "$ALL_PIDS"
sleep 4
AGENT0="$(agent_addr 0)"
AGENT1="$(agent_addr 1)"
# Epoch + scheduled pool from the replayed status (covers the case
# where the live poll in E2 missed the nodes).
EPOCH_R="$(cli_status_field "$BASE_RPC_PORT" epoch)"
POOL_R="$(cli_status_field "$BASE_RPC_PORT" epoch_reward_pool_scheduled)"
[ -n "$EPOCH_R" ] || fail "Phase E3: replay status has no epoch"
[ "$EPOCH_R" -ge 9 ] 2>/dev/null || fail "Phase E3: replay epoch is $EPOCH_R, expected >= 9"
[ "$POOL_R" = "7192" ] || fail "Phase E3: replay scheduled pool is $POOL_R at epoch $EPOCH_R, expected 7192"
note "Phase E3: replay epoch $EPOCH_R, scheduled pool $POOL_R (halved at epoch 5)"
# Early-epoch pool: the schedule at epoch 0 is 14,384 by the
# halving rule (pool(e) = 14,384 >> (e // 5)); the replay is past
# epoch 5, so check the rule arithmetically in the model below
# instead of polling a past epoch.
P0_JSON="$(rpc_points "$BASE_RPC_PORT" "$AGENT0")"
P1_JSON="$(rpc_points "$BASE_RPC_PORT" "$AGENT1")"
B0="$(rpc_balance "$BASE_RPC_PORT" "$AGENT0")"
B1="$(rpc_balance "$BASE_RPC_PORT" "$AGENT1")"
[ "$B0" -ge 0 ] 2>/dev/null || fail "Phase E3: could not read agent0 balance"
[ "$B1" -ge 0 ] 2>/dev/null || fail "Phase E3: could not read agent1 balance"
kill "$REPLAY_PID" 2>/dev/null || true
# Exact model check in Python.
P0_JSON="$P0_JSON" P1_JSON="$P1_JSON" B0="$B0" B1="$B1" \
AGENT0="$AGENT0" AGENT1="$AGENT1" AGENT_FUND="$AGENT_FUND" \
EPOCH_BLOCKS="$EPOCH_BLOCKS" HALVING_INTERVAL="$HALVING_INTERVAL" \
EPOCH_R="$EPOCH_R" \
python3 <<'PYEOF' || fail "Phase E3: settlement + burn model mismatch (see above)"
import json, os, sys

def points_of(raw):
    d = json.loads(raw)
    assert d.get("ok"), f"get_points failed: {raw[:200]}"
    by_epoch = {int(x["epoch"]): int(x["points"]) for x in d["result"]["by_epoch"]}
    return by_epoch, int(d["result"]["total"])

p0, total0 = points_of(os.environ["P0_JSON"])
p1, total1 = points_of(os.environ["P1_JSON"])
b0 = int(os.environ["B0"]); b1 = int(os.environ["B1"])
a0 = os.environ["AGENT0"]; a1 = os.environ["AGENT1"]
fund = int(os.environ["AGENT_FUND"])
halving = int(os.environ["HALVING_INTERVAL"])
# The replay epoch (9 at height 180). Epochs 0..EPOCH_R-1 are
# complete; epochs 0..EPOCH_R-3 have settled (e+3 <= EPOCH_R);
# burns were charged for epochs 4..EPOCH_R-1. The current epoch
# is in progress and excluded.
EXIT_EPOCH = int(os.environ["EPOCH_R"])
SETTLED_THROUGH = EXIT_EPOCH - 3
BURN_THROUGH = EXIT_EPOCH - 1

def pool(epoch):
    return 14384 >> (epoch // halving)

def distribute(pool_amt, entries):
    # ADR-082: floor shares + leftover one unit at a time to the
    # lowest addresses (by address bytes).
    total = sum(p for _, p in entries)
    if total == 0 or pool_amt == 0:
        return {a: 0 for a, _ in entries}
    out = {a: pool_amt * p // total for a, p in entries}
    leftover = pool_amt - sum(out.values())
    for a, _ in sorted(entries):
        if leftover <= 0:
            break
        out[a] += 1
        leftover -= 1
    assert leftover == 0, "distribute leftover did not clear"
    return out

total_points = total0 + total1
print(f"agent0 points total={total0} by_epoch={p0}")
print(f"agent1 points total={total1} by_epoch={p1}")
assert total_points >= 1, "no points earned at all — the agents did not mine"
# Burns must actually have been charged: at least one point in
# epochs >= 4 (otherwise the burn term is zero and the test
# would pass without ever exercising the charge).
burn_points = sum(p0.get(e, 0) + p1.get(e, 0) for e in range(4, BURN_THROUGH + 1))
print(f"points in burn epochs 4-{BURN_THROUGH}: {burn_points}")
assert burn_points >= 1, f"no points earned in epochs 4-{BURN_THROUGH} — burn charge never exercised"

for agent, pts, bal in ((a0, p0, b0), (a1, p1, b1)):
    expected = fund
    for e in range(0, SETTLED_THROUGH + 1):
        entries = [(a0, p0.get(e, 0)), (a1, p1.get(e, 0))]
        expected += distribute(pool(e), entries)[agent]
    burn = 500 * sum(pts.get(e, 0) for e in range(4, BURN_THROUGH + 1))
    expected -= burn
    no_burn = expected + burn
    print(f"agent {agent[:12]}... balance={bal} expected={expected} "
          f"(settled +{expected - fund + burn}, burn -{burn})")
    assert bal == expected, (
        f"balance mismatch for {agent[:12]}...: actual {bal} != expected {expected} "
        f"(fund {fund}, burn {burn})")
    assert bal < no_burn, "balance equals the no-burn model — burn was not charged"
print("Phase E3 model: EXACT match for both agents (settlement + halving + burn suspension + burn charge)")
PYEOF
note "Phase E3 PASS: settlement + burn model matches exactly for both agents"

note "Phase 12 testnet PASS (epochs advance, pool halves at epoch 5, settlement + burn exact)"
PHASE12_OK=1
exit 0
