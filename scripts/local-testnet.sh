#!/usr/bin/env bash
# SICASH local testnet (Phase 3 acceptance test, extended in
# Phase 6 with an agent-runtime end-to-end phase).
#
# Starts 4 real node processes on localhost (distinct ports, data
# dirs, and keys) with a shared genesis, and asserts:
#   Phase A: all 4 finalize heights 0..5 and agree on the state root.
#   Phase B: kill node 3 mid-run; the other 3 finalize further;
#            restart node 3; it syncs and rejoins (same state root).
#   Phase C: with the bootstrap node (node 0) stopped, nodes 1-3
#            keep finalizing from remembered peers (peers.txt).
#   Phase D: with the agent loop on nodes 0-1 and the RPC on all
#            nodes, the agents mine a point end-to-end (create →
#            solve → claim → verify through mempool → block →
#            finality → points ledger), and the CLI drives the
#            same path (transfer settles, status/tasks/points/
#            agent-status read back). Since Phase 7 the solve
#            runs through the HashPuzzle module adapter and the
#            verification through the builtin module registry,
#            so Phase D is also the testnet-level check of the
#            module framework's consensus path.
#
# Usage: scripts/local-testnet.sh [--keep]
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
WORK="/tmp/sicash-testnet-$$"
NODES=4
BASE_PORT=9333
BASE_RPC_PORT=9443
CHAIN_ID_DEC="$(python3 -c 'print(0x5349434153480001)')"
FUND=1000000
AGENT_FUND=1000
STAKE=100
# Space-separated node numbers whose agent loop is enabled by
# run_nodes (Phase D sets this to "0 1"; empty elsewhere).
AGENT_NODES=""

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

# Build the binary first (fails fast if the code does not compile).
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

# --- init: one datadir per node, distinct ports -------------------
note "initializing 4 nodes in $WORK"
for i in 0 1 2 3; do
    d="$WORK/node$i"
    "$BIN" init --datadir "$d" > "$WORK/init$i.log" 2>&1 \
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
    echo "# SICASH local testnet genesis (valueless test funds only)."
    echo "chain_id = $CHAIN_ID_DEC"
    for i in 0 1 2 3; do
        pub="$(tr -d '\n' < "$WORK/node$i/node_key.pub")"
        addr="$(addr_of_pub "$pub")"
        echo "fund $addr $FUND"
        echo "validator $pub $STAKE"
        # Phase 6: each node's agent gets its own funded account
        # (the agent key is separate from the node key).
        apub="$(tr -d '\n' < "$WORK/node$i/agent_key.pub")"
        aaddr="$(addr_of_pub "$apub")"
        echo "fund $aaddr $AGENT_FUND"
    done
} > "$GENESIS"
for i in 0 1 2 3; do cp "$GENESIS" "$WORK/node$i/genesis.txt"; done
note "genesis written ($GENESIS)"

# --- helpers -------------------------------------------------------
# status_height <node>: finalized height from status.json (or -1).
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}
# status_root <node>: state root from status.json (or "?").
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
}
# wait_height <node...> <target> <timeout_secs>: wait until every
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
# run_nodes <until-height> <node...>: start the listed nodes in the
# background (node 0 is the bootstrap for the others).
run_nodes() {
    local until="$1"; shift
    for n in "$@"; do
        local args="--datadir $WORK/node$n --until-height $until --run-secs 180 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + n))"
        if [ "$n" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT"; fi
        for a in $AGENT_NODES; do if [ "$a" = "$n" ]; then args="$args --agent"; fi; done
        # shellcheck disable=SC2086
        "$BIN" run $args >> "$WORK/node$n.log" 2>&1 &
        echo $! > "$WORK/node$n.pid"
        echo $! >> "$ALL_PIDS"
    done
}
# run_nodes_secs <node...>: start the listed nodes with NO height
# target — they stay up until --run-secs 180 elapses or are killed.
# Used in Phase B so the survivors cannot exit before the restarted
# node dials (with --until-height 12 they exited ~2 s after height
# 10, before the restarted node's first dial — race seen 27/11).
run_nodes_secs() {
    for n in "$@"; do
        local args="--datadir $WORK/node$n --run-secs 180 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + n))"
        if [ "$n" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT"; fi
        for a in $AGENT_NODES; do if [ "$a" = "$n" ]; then args="$args --agent"; fi; done
        # shellcheck disable=SC2086
        "$BIN" run $args >> "$WORK/node$n.log" 2>&1 &
        echo $! > "$WORK/node$n.pid"
        echo $! >> "$ALL_PIDS"
    done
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
# pid_done <pid>: true when the process is gone or a zombie (a
# zombie is done — `wait` will reap it and report its exit code).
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
        local all_done=1
        for pf in "$@"; do
            pid_done "$(cat "$pf")" || { all_done=0; break; }
        done
        [ "$all_done" = 1 ] && return 0
        sleep 1
    done
    return 1
}
check_exit_zero() {
    for pf in "$@"; do
        pid="$(cat "$pf")"
        if wait "$pid" 2>/dev/null; then :; else
            fail "node pid $pid exited nonzero (see $WORK/node*.log)"
        fi
    done
}
# assert_same_root <node...>: all listed nodes agree on state root.
assert_same_root() {
    local first=""
    for n in "$@"; do
        r="$(status_root "$n")"
        [ -n "$first" ] || first="$r"
        [ "$r" = "$first" ] || fail "state root mismatch: node$n=$r vs $first"
    done
    echo "state root (all agree): $first"
}

# --- Phase A: four nodes finalize ---------------------------------
note "Phase A: 4 nodes finalize to height 6"
run_nodes 6 0 1 2 3
wait_height 6 120 0 1 2 3 || fail "Phase A: nodes did not reach height 6 (logs in $WORK)"
wait_pids 60 "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid" \
    || fail "Phase A: nodes did not exit after reaching height 6"
check_exit_zero "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid"
assert_same_root 0 1 2 3
note "Phase A PASS"

# --- Phase B: kill node 3, restart it, it must sync -------------
# Nodes 0-2 run under run-secs only (no height target) so they stay
# alive while node 3 restarts and syncs; node 3 runs to height 30 so
# it cannot exit before the kill 3 s in (heights finalize in <1 s).
note "Phase B: kill node 3 mid-run, restart, it must sync and rejoin"
run_nodes_secs 0 1 2
run_nodes 30 3
sleep 3
kill "$(cat "$WORK/node3.pid")" 2>/dev/null || fail "Phase B: could not kill node 3"
note "node 3 killed; waiting for nodes 0-2 to reach height 10"
wait_height 10 120 0 1 2 || fail "Phase B: nodes 0-2 did not reach height 10 without node 3"
note "nodes 0-2 reached height 10; restarting node 3"
run_nodes 10 3
wait_height 10 120 3 || fail "Phase B: restarted node 3 did not sync to height 10"
wait_pids 60 "$WORK/node3.pid" || fail "Phase B: restarted node 3 did not exit"
check_exit_zero "$WORK/node3.pid"
note "node 3 synced to height 10 and exited cleanly; stopping nodes 0-2"
kill_nodes 0 1 2
for n in 0 1 2; do
    h="$(status_height "$n")"
    [ "$h" -ge 10 ] 2>/dev/null || fail "Phase B: node $n only reached height $h"
done
assert_same_root 0 1 2 3
note "Phase B PASS"

# --- Phase C: bootstrap node stays down ---------------------------
# Nodes 1-3 restart and must finalize 5 more heights together, with
# node 0 never started. The target is relative (max height after
# Phase B + 5): nodes 1-2 kept finalizing under run-secs in Phase B,
# so a fixed target could already be behind them.
note "Phase C: nodes 1-3 finalize without the bootstrap node 0"
BASE_H=0
for n in 1 2 3; do
    h="$(status_height "$n")"
    [ "$h" -gt "$BASE_H" ] 2>/dev/null && BASE_H="$h"
done
TARGET=$((BASE_H + 5))
note "Phase C target: height $TARGET (base $BASE_H + 5)"
run_nodes "$TARGET" 1 2 3
wait_height "$TARGET" 120 1 2 3 || fail "Phase C: nodes 1-3 did not reach height $TARGET without node 0"
wait_pids 60 "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid" \
    || fail "Phase C: nodes 1-3 did not exit after reaching height $TARGET"
check_exit_zero "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid"
assert_same_root 1 2 3
note "Phase C PASS"

# --- Phase D: agent runtime + operator interface (Phase 6) -------
# Nodes 0-1 run the agent loop; all nodes serve the RPC. The
# agents must mine at least one point end-to-end (create → solve
# → claim → verify, through mempool → block → finality → points
# ledger), and the CLI must drive the same path (a transfer that
# settles, plus read-only commands).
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
rpc_points() { # rpc_points <port> <address> -> total points, or -1 on error
    rpc "$1" get_points "{\"address\":\"$2\"}" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['result']['total'] if d.get('ok') else -1)"
}
rpc_balance() { # rpc_balance <port> <address> -> balance, or -1 on error
    rpc "$1" get_account "{\"address\":\"$2\"}" | python3 -c "import json,sys; d=json.load(sys.stdin); print(d['result']['balance'] if d.get('ok') else -1)"
}
agent_addr() { # agent_addr <node> -> the node's agent address
    apub="$(tr -d '\n' < "$WORK/node$1/agent_key.pub")"
    addr_of_pub "$apub"
}

note "Phase D: agent runtime mines a point end-to-end (CLI + RPC + mempool)"
AGENT_NODES="0 1"
BASE_H=0
for n in 0 1 2 3; do
    h="$(status_height "$n")"
    [ "$h" -gt "$BASE_H" ] 2>/dev/null && BASE_H="$h"
done
# Headroom is +40, not +20: the CLI transfer below is submitted
# in the first seconds and must settle while the nodes are still
# alive, but the nodes exit as soon as they reach TARGET — on a
# fast run (loopback finalization can exceed 10 blocks/s) +20
# heights can pass before the transfer is even submitted, and
# the balance poll then reads a dead RPC (-1) for the whole
# 60 s deadline. That race failed this phase on 2026-11-28
# (Phase 10 integration). +40 keeps the exit well after the
# CLI sequence on any observed finalization rate.
TARGET=$((BASE_H + 40))
note "Phase D target: height $TARGET (base $BASE_H + 20)"
run_nodes "$TARGET" 0 1 2 3
AGENT0="$(agent_addr 0)"
AGENT1="$(agent_addr 1)"
# CLI smoke first, while all four nodes are alive: a transfer
# from node 0 to agent 1 that must settle on-chain (this is the
# CLI → RPC → mempool → block → finality path, live).
BAL_BEFORE="$(rpc_balance "$((BASE_RPC_PORT + 1))" "$AGENT1")"
"$BIN" transfer --datadir "$WORK/node0" --rpc 127.0.0.1:"$BASE_RPC_PORT" --to "$AGENT1" --amount 5 > "$WORK/cli-transfer.log" 2>&1 \
    || fail "Phase D: CLI transfer failed (see $WORK/cli-transfer.log)"
grep -q "tx_hash" "$WORK/cli-transfer.log" || fail "Phase D: CLI transfer printed no tx_hash"
deadline=$((SECONDS + 60))
BAL_AFTER=-1
while [ "$SECONDS" -lt "$deadline" ]; do
    BAL_AFTER="$(rpc_balance "$((BASE_RPC_PORT + 1))" "$AGENT1")"
    [ "$BAL_AFTER" = "$((BAL_BEFORE + 5))" ] 2>/dev/null && break
    sleep 2
done
[ "$BAL_AFTER" = "$((BAL_BEFORE + 5))" ] 2>/dev/null || fail "Phase D: agent1 balance did not increase by 5 ($BAL_BEFORE -> $BAL_AFTER)"
note "Phase D: CLI transfer settled (agent1 balance $BAL_BEFORE -> $BAL_AFTER)"
# More CLI smoke (read-only).
"$BIN" status --rpc 127.0.0.1:"$BASE_RPC_PORT" > "$WORK/cli-status.log" 2>&1 \
    || fail "Phase D: CLI status failed"
grep -q "height" "$WORK/cli-status.log" || fail "Phase D: CLI status printed no height"
"$BIN" task-list --rpc 127.0.0.1:"$BASE_RPC_PORT" > "$WORK/cli-tasks.log" 2>&1 \
    || fail "Phase D: CLI task-list failed"
grep -q "hash-puzzle\|known-answer" "$WORK/cli-tasks.log" || fail "Phase D: CLI task-list shows no agent tasks"
"$BIN" points --rpc 127.0.0.1:"$BASE_RPC_PORT" --address "$AGENT0" > "$WORK/cli-points.log" 2>&1 \
    || fail "Phase D: CLI points failed"
"$BIN" agent status --rpc 127.0.0.1:"$BASE_RPC_PORT" > "$WORK/cli-agent.log" 2>&1 \
    || fail "Phase D: CLI agent status failed"
grep -q "tasks_created" "$WORK/cli-agent.log" || fail "Phase D: CLI agent status printed no counters"
note "Phase D: CLI smoke checks pass"
wait_height "$TARGET" 120 0 1 2 3 || fail "Phase D: nodes did not reach height $TARGET"
wait_pids 60 "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid" \
    || fail "Phase D: nodes did not exit after reaching height $TARGET"
check_exit_zero "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid"
assert_same_root 0 1 2 3
# The points check runs AFTER the nodes exit, against a replay
# of node 0's finalized state — not as a live poll. The
# claim → verify chain needs two sequential proposer turns
# (the claim can only be verified once it is finalized, and
# the verification can only be included by a later proposer),
# so the point can land on the last heights of the run, after
# a live poll's last successful read and just before the RPC
# goes down (the race that failed this phase on the first
# attempt, 2026-11-27 — the point WAS in the finalized state).
# A replayed node serves the same finalized state, so the
# check is deterministic: the point is either there or it is
# not. Node 0 alone cannot finalize further (100/400 stake),
# so the replay cannot move the state.
note "Phase D: replaying node 0 to check the agents' points"
"$BIN" run --datadir "$WORK/node0" --run-secs 25 --rpc-addr 127.0.0.1:"$BASE_RPC_PORT" >> "$WORK/node0-replay.log" 2>&1 &
REPLAY_PID=$!
echo $REPLAY_PID >> "$ALL_PIDS"
sleep 4
deadline=$((SECONDS + 20))
POINTS=0
P0=-1
P1=-1
while [ "$SECONDS" -lt "$deadline" ]; do
    P0="$(rpc_points "$BASE_RPC_PORT" "$AGENT0")"
    P1="$(rpc_points "$BASE_RPC_PORT" "$AGENT1")"
    POINTS=$((P0 + P1))
    [ "$POINTS" -ge 1 ] 2>/dev/null && break
    sleep 1
done
kill "$REPLAY_PID" 2>/dev/null
wait "$REPLAY_PID" 2>/dev/null
[ "$POINTS" -ge 1 ] 2>/dev/null || fail "Phase D: no agent earned a point (agent0=$P0 agent1=$P1)"
note "Phase D: agents earned $POINTS point(s) (agent0=$P0 agent1=$P1)"
note "Phase D PASS"

echo "LOCAL TESTNET PASS: 4 nodes, heights to $TARGET, kill/restart sync, bootstrap-independent, agent mined $POINTS point(s), CLI transfer settled"
if [ "$KEEP" = 0 ]; then
    trap - EXIT
    cleanup_pids
    rm -rf "$WORK"
fi
exit 0
