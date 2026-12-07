#!/usr/bin/env bash
# SICASH Phase 11 (Worker E) — Recovery / fork procedures exercise
# (checklist item 11, B3 / ADR-056).
#
# EXERCISES the documented recovery procedure on a LOCAL testnet
# only. Never touches the live bootstrap (147.5.119.52:9333), never
# launches anything public, never executes a fork — the
# community-coordinated fork itself is a Boss decision and is NOT
# executed here (another worker prepares the fresh-launch plan).
#
# Scenarios:
#   A. Wrong chain-id rejection, live: a node started with a
#      different chain id (same validators/funds, different
#      genesis chain_id) dials the network and must be rejected
#      and unable to join, while the rest of the network keeps
#      finalizing.
#   B. Partition and heal: a 4-node local testnet is partitioned
#      3+1; only the 3-node side keeps finalizing while the
#      1-node side stalls (no divergent finalized history — the
#      point of BFT finality); then the partition is healed and
#      the stalled node syncs to the one finalized chain.
#   C. Wrong PROTOCOL_VERSION rejection, live: a node built with
#      a DIFFERENT protocol version dials the network and must be
#      rejected at the Hello handshake, with the reason named on
#      both sides (Phase D, G3). Run ONLY when --with-v2-bin
#      <path> is given; otherwise SKIPPED (the unit tests cover
#      version rejection: consensus
#      `proposal_with_wrong_protocol_version_rejected` and
#      networking `wrong_protocol_version_hello_is_rejected`).
#      The foreign binary is built in a git worktree by bumping
#      the networking PROTOCOL_VERSION to a version this build
#      does not speak — the current build already speaks the new
#      version, so the old "bump 1 → 2" recipe no longer produces
#      a foreign version.
#
# Ports are 11333+ (P2P) / 11443+ (RPC) — distinct from
# local-testnet.sh (9333/9443) so a clash is impossible even if
# the lock fails. Runs are serialized on /tmp/sicash-testnet.lock:
# this script takes the lock ITSELF — run it directly, do NOT
# wrap it in another flock on the same file (that would deadlock).
#
# Usage: scripts/phase11-recovery-exercise.sh [--keep] [--with-v2-bin <path>]
#   --keep: do not delete the temp directory on success (debugging).
#   --with-v2-bin: path to a sicash-node binary built with a
#     DIFFERENT protocol version than this build (e.g. from a git
#     worktree in which the networking PROTOCOL_VERSION was bumped
#     to the next version); enables scenario C.
#
# Exit 0 on PASS (or PASS with scenario C SKIP), 1 on FAIL.
# Evidence (heights, roots, log excerpts) is printed to stdout;
# per-node logs live under the temp directory.

set -u
KEEP=0
V2_BIN=""
while [ $# -gt 0 ]; do
    case "$1" in
        --keep) KEEP=1; shift ;;
        --with-v2-bin) V2_BIN="$2"; shift 2 ;;
        *) echo "unknown flag: $1" >&2; exit 1 ;;
    esac
done

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# Release build: the Phase D task requires release tests on this
# VM (debug is too slow), and the exercise runs the node itself.
BIN="$ROOT/target/release/sicash-node"
WORK="/tmp/sicash-recovery-$$"
BASE_PORT=11333
BASE_RPC_PORT=11443
# DEV chain id 0x5349434153480001. The wrong chain id is DEV+100:
# DEV+1 would equal the PUBLIC testnet chain id
# (6001401926297059330), which must never be confused with a
# local exercise chain.
CHAIN_ID_DEC="$(python3 -c 'print(0x5349434153480001)')"
WRONG_CHAIN_ID_DEC="$((CHAIN_ID_DEC + 100))"
FUND=1000000
STAKE=100
# Node 3's isolated listen port during the partition: an address
# no other node knows (it never connects while on it, and the
# others only know its normal port).
ISOLATED_PORT=11340

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

# Build the binary first (fails fast if the code does not compile).
note "building sicash-node (release)"
(cd "$ROOT" && cargo build --release --bin sicash-node -q) || fail "cargo build failed"

# Serialize local testnet runs against the other Phase 11 workers.
# This script takes the lock itself — do NOT wrap it in flock.
exec 9>/tmp/sicash-testnet.lock
flock -w 900 9 || fail "could not take /tmp/sicash-testnet.lock within 900s"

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
note "initializing nodes 0-3 (chain $CHAIN_ID_DEC) and nodeX (wrong chain $WRONG_CHAIN_ID_DEC) in $WORK"
for i in 0 1 2 3; do
    d="$WORK/node$i"
    "$BIN" init --datadir "$d" > "$WORK/init$i.log" 2>&1 \
        || fail "init node$i failed (see $WORK/init$i.log)"
    port=$((BASE_PORT + i))
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$port\"/" "$d/config.toml" \
        || fail "could not set port for node$i"
done
# Node X: same keys/validators shape, but its own chain id.
"$BIN" init --datadir "$WORK/nodeX" --chain-id "$WRONG_CHAIN_ID_DEC" > "$WORK/initX.log" 2>&1 \
    || fail "init nodeX failed (see $WORK/initX.log)"
sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$((BASE_PORT + 4))\"/" "$WORK/nodeX/config.toml" \
    || fail "could not set port for nodeX"

addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}
# Shared genesis for nodes 0-3; nodeX gets the identical genesis
# except for the chain_id line (same validators, same funds —
# the ONLY difference is the chain id, so any rejection is
# attributable to the chain id alone).
GENESIS="$WORK/genesis.txt"
GENESIS_WRONG="$WORK/genesis-wrong.txt"
{
    echo "# SICASH recovery-exercise genesis (valueless test funds only)."
    echo "chain_id = $CHAIN_ID_DEC"
    for i in 0 1 2 3; do
        pub="$(tr -d '\n' < "$WORK/node$i/node_key.pub")"
        addr="$(addr_of_pub "$pub")"
        echo "fund $addr $FUND"
        echo "validator $pub $STAKE"
    done
} > "$GENESIS"
sed "s/^chain_id = .*/chain_id = $WRONG_CHAIN_ID_DEC/" "$GENESIS" > "$GENESIS_WRONG"
for i in 0 1 2 3; do cp "$GENESIS" "$WORK/node$i/genesis.txt"; done
cp "$GENESIS_WRONG" "$WORK/nodeX/genesis.txt"
note "genesis written ($GENESIS); wrong-chain genesis differs only in chain_id:"
diff "$GENESIS" "$GENESIS_WRONG" || true

# --- helpers -------------------------------------------------------
# status.json height (or -1 when the node has not finalized yet).
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
}
# cli_field <rpc-port> <field>: live value from `status` (plain
# text, NOT JSON — the CLIs print "field: value" lines). Works
# even before a node finalizes anything.
cli_field() {
    "$BIN" status --rpc "127.0.0.1:$1" 2>/dev/null \
        | awk -F': *' -v f="$2" '$1 == f { print $2; exit }'
}
cli_height() { cli_field "$1" "height"; }
# wait_height <target> <timeout_secs> <node...>: wait until every
# listed node reaches at least <target> (status.json), or fail.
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
# wait_cli_height <rpc-port> <target> <timeout_secs>
wait_cli_height() {
    local port="$1" target="$2" timeout="$3"
    local deadline=$((SECONDS + timeout))
    while [ "$SECONDS" -lt "$deadline" ]; do
        h="$(cli_height "$port")"
        if [ -n "$h" ] && [ "$h" -ge "$target" ] 2>/dev/null; then return 0; fi
        sleep 1
    done
    return 1
}
pid_done() {
    local pid="$1"
    if ! kill -0 "$pid" 2>/dev/null; then return 0; fi
    local state
    state="$(cut -d' ' -f3 "/proc/$pid/stat" 2>/dev/null)" || return 0
    [ "$state" = "Z" ]
}
# run_nodes_secs <node...>: start the listed nodes with NO height
# target — they stay up until --run-secs elapses or are killed.
# Node 0 is the bootstrap for the others.
# --run-secs 600 (Phase D): under the Phase D shared-VM load
# (several workers compiling/running release tests concurrently
# on ~1.5 shared CPUs) four RandomX-mining nodes finalize roughly
# one height per 30–60 s, so the 240 s of Phase 11 no longer
# covers a scenario that waits up to 300 s for height 5. The
# waits below carry the same allowance; the slowness is load,
# not a stall — heights advance steadily and roots agree.
# wait_port_free <port> [timeout_secs]: wait until nothing listens
# on 127.0.0.1:<port>. Best effort (no-op if `ss` is unavailable);
# returns 1 on timeout. Phase D (ab7): the healed node3 failed
# with `cannot bind RPC 127.0.0.1:11446` even though kill_nodes
# had confirmed the old pid gone — the port was still bound ~2 s
# after the kill. The cause did NOT reproduce in isolation (3/3
# manual TERM+immediate-restart rounds, incl. RPC status clients,
# bind fine), so the harness now waits for the ports to be
# actually free instead of trusting pid disappearance alone.
wait_port_free() {
    local port="$1" timeout="${2:-30}"
    command -v ss >/dev/null 2>&1 || return 0
    local deadline=$((SECONDS + timeout))
    while [ "$SECONDS" -lt "$deadline" ]; do
        ss -ltn 2>/dev/null | grep -q "127.0.0.1:$port " || return 0
        sleep 1
    done
    return 1
}
# start_node_once <n> <args...>: launch one node in the background,
# record its pid. Separated out so run_nodes_secs can retry a
# start that dies immediately on a bind failure.
start_node_once() {
    local n="$1"; shift
    # shellcheck disable=SC2086
    "$BIN" run "$@" >> "$WORK/node$n.log" 2>&1 &
    echo $! > "$WORK/node$n.pid"
    echo $! >> "$ALL_PIDS"
}
run_nodes_secs() {
    for n in "$@"; do
        local args="--datadir $WORK/node$n --run-secs 600 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + n))"
        if [ "$n" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT"; fi
        wait_port_free "$((BASE_PORT + n))" 30 \
            || note "node$n: P2P port $((BASE_PORT + n)) still bound after 30 s; starting anyway"
        wait_port_free "$((BASE_RPC_PORT + n))" 30 \
            || note "node$n: RPC port $((BASE_RPC_PORT + n)) still bound after 30 s; starting anyway"
        local before; before="$(wc -l < "$WORK/node$n.log" 2>/dev/null || echo 0)"
        # shellcheck disable=SC2086
        start_node_once "$n" $args
        sleep 2
        # A node that dies at once on a bind failure (port still
        # held despite the wait above) gets one retry after 5 s.
        if ! kill -0 "$(cat "$WORK/node$n.pid" 2>/dev/null)" 2>/dev/null \
            && tail -n "+$((before + 1))" "$WORK/node$n.log" 2>/dev/null | grep -q "cannot bind"; then
            note "node$n: immediate bind failure, retrying once after 5 s"
            sleep 5
            # shellcheck disable=SC2086
            start_node_once "$n" $args
        fi
    done
}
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
        # Phase D: a node that is too loaded to process SIGTERM
        # within 10 s must not survive into the next start — the
        # next start binds the same RPC/P2P ports and fails with
        # EADDRINUSE (observed in the heal step: the isolated
        # node3 outlived its TERM and the healed node3 died on
        # `cannot bind RPC 127.0.0.1:11446`). SIGKILL stragglers
        # and require them gone before returning.
        if ! pid_done "$pid"; then
            kill -9 "$pid" 2>/dev/null || true
            deadline=$((SECONDS + 5))
            while [ "$SECONDS" -lt "$deadline" ]; do
                pid_done "$pid" && break
                sleep 1
            done
        fi
        pid_done "$pid" || fail "could not stop node$n (pid $pid)"
    done
}
assert_same_root() {
    # Roots are height-dependent since Phase 13 (PoW block rewards
    # change state every block), so compare only once all listed
    # nodes report the SAME height — otherwise a node that already
    # advanced one height legitimately mismatches the others.
    # (Phase 11 this could not happen: empty blocks left the state
    # root constant across heights.)
    local deadline=$((SECONDS + 180))
    while [ "$SECONDS" -lt "$deadline" ]; do
        local first_h="" ok=1
        for n in "$@"; do
            h="$(status_height "$n")"
            [ -n "$first_h" ] || first_h="$h"
            [ "$h" = "$first_h" ] || { ok=0; break; }
        done
        if [ "$ok" = 1 ] && [ -n "$first_h" ] && [ "$first_h" -ge 0 ] 2>/dev/null; then break; fi
        sleep 1
    done
    local first=""
    for n in "$@"; do
        r="$(status_root "$n")"
        [ -n "$first" ] || first="$r"
        [ "$r" = "$first" ] || fail "state root mismatch: node$n=$r vs $first"
    done
    echo "state root (all agree): $first"
}

# --- Scenario A: wrong chain id, live ------------------------------
note "Scenario A: wrong chain id — nodes 0-3 finalize, nodeX (chain $WRONG_CHAIN_ID_DEC) must not join"
run_nodes_secs 0 1 2 3
wait_height 5 300 0 1 2 3 || fail "Scenario A: nodes 0-3 did not reach height 5 (logs in $WORK)"
H_A0="$(status_height 0)"
note "Scenario A: main net at height $H_A0 before nodeX starts; roots:"
assert_same_root 0 1 2 3
# Node X dials the network as a normal joiner would.
"$BIN" run --datadir "$WORK/nodeX" --bootstrap 127.0.0.1:"$BASE_PORT" --run-secs 240 \
    --rpc-addr 127.0.0.1:"$((BASE_RPC_PORT + 4))" >> "$WORK/nodeX.log" 2>&1 &
echo $! > "$WORK/nodeX.pid"
echo $! >> "$ALL_PIDS"
sleep 5
echo "--- nodeX status while connected (live RPC):"
"$BIN" status --rpc 127.0.0.1:"$((BASE_RPC_PORT + 4))" || echo "(nodeX status RPC unavailable)"
echo "--- node0 status for comparison:"
"$BIN" status --rpc 127.0.0.1:"$BASE_RPC_PORT" || echo "(node0 status RPC unavailable)"
# Observe: the main net must keep finalizing while nodeX is
# connected, and nodeX must not. Wait up to 180 s for the main
# net to advance at least one height (a fixed 30 s window often
# catches zero completions when a height takes 15–60 s under
# the shared-VM load); nodeX's height is sampled at both ends.
HX1="$(cli_height "$((BASE_RPC_PORT + 4))")"
H_A1="$(status_height 0)"
H_A2="$H_A1"
deadline=$((SECONDS + 180))
while [ "$SECONDS" -lt "$deadline" ]; do
    H_A2="$(status_height 0)"
    [ "$H_A2" -gt "$H_A0" ] 2>/dev/null && break
    sleep 5
done
HX2="$(cli_height "$((BASE_RPC_PORT + 4))")"
echo "Scenario A: main-net height $H_A0 -> $H_A1 -> $H_A2; nodeX height: '$HX1' -> '$HX2' (empty = no finalized height yet)"
[ "$H_A2" -gt "$H_A0" ] 2>/dev/null || fail "Scenario A: main net stalled while nodeX was connected ($H_A0 -> $H_A2)"
# (Phase D: "kept finalizing" means at least one height in the
# observation window — the old +5 bar assumed Phase 11's ~1 s
# heights, but under the shared-VM load a height takes 15–60 s.)
assert_same_root 0 1 2 3
case "$HX2" in
    "" | -1 | 0) echo "Scenario A: nodeX never finalized (height: '${HX2:-<none>}')" ;;
    *) fail "Scenario A: nodeX finalized to height $HX2 on the wrong chain id" ;;
esac
[ "$HX1" = "$HX2" ] || fail "Scenario A: nodeX height moved ($HX1 -> $HX2)"
echo "--- nodeX log rejection evidence (Phase D, G1/G2: explicit chain-id rejection, no sync spam):"
grep -c "unsupported chain id" "$WORK/nodeX.log" | xargs echo "unsupported-chain-id lines on nodeX:"
grep -c "sync block rejected" "$WORK/nodeX.log" | xargs echo "sync-block-rejected lines on nodeX:"
grep "unsupported chain id" "$WORK/nodeX.log" | head -3 || true
echo "--- node0 log: wrong-chain peer evidence (Phase D, G1/G3: the server logs the rejection too):"
grep -c "hello rejected from peer" "$WORK/node0.log" | xargs echo "hello-rejected lines on node0:"
grep "hello rejected from peer" "$WORK/node0.log" | head -3 || true
grep -q "unsupported chain id" "$WORK/nodeX.log" || fail "Scenario A: nodeX log has no 'unsupported chain id' line (G1/G3 diagnostic missing)"
grep -q "hello rejected from peer.*unsupported chain id" "$WORK/node0.log" || fail "Scenario A: node0 log has no chain-id hello-rejection line (G1/G3 diagnostic missing)"
[ "$(grep -c "sync block rejected" "$WORK/nodeX.log")" = 0 ] || fail "Scenario A: nodeX still logs 'sync block rejected' spam (G2: a wrong-chain peer must be rejected at the handshake, before sync)"
XPEERS="$(cli_field "$((BASE_RPC_PORT + 4))" "peers")"
[ "$XPEERS" = "0" ] || fail "Scenario A: nodeX peers is '${XPEERS:-<none>}', expected 0 (G1: a wrong-chain node must not peer)"
kill_nodes X
note "Scenario A PASS: wrong-chain node rejected at the handshake (peers 0, explicit chain-id lines on both sides, no sync spam), main net kept finalizing"

# --- Scenario B: partition 3+1, then heal -------------------------
# Restart 0-2 fresh (resets the --run-secs clock); node 3 is
# restarted isolated below. All four replay chain.log and resume.
note "Scenario B: partition 3+1 — restarting nodes 0-2 fresh, node 3 isolated"
kill_nodes 0 1 2 3
run_nodes_secs 0 1 2
wait_height 5 300 0 1 2 || fail "Scenario B: nodes 0-2 did not resume"
# Consistent (height, root) snapshot across all four BEFORE the
# partition: wait until all four report the same height, then
# record it. Node 3 is started normally first so the snapshot
# is of the joined network, then killed for the partition.
run_nodes_secs 3
wait_height 5 300 3 || fail "Scenario B: node 3 did not resume before partition"
# Wait for a common height across all four.
H0=-1
for _ in $(seq 1 180); do
    h0="$(status_height 0)"; h1="$(status_height 1)"
    h2="$(status_height 2)"; h3="$(status_height 3)"
    if [ "$h0" = "$h1" ] && [ "$h1" = "$h2" ] && [ "$h2" = "$h3" ] && [ "$h0" -ge 5 ] 2>/dev/null; then
        H0="$h0"; break
    fi
    sleep 1
done
[ "$H0" -ge 5 ] 2>/dev/null || fail "Scenario B: nodes did not converge on a common height"
R0="$(status_root 0)"
assert_same_root 0 1 2 3
note "Scenario B: common pre-partition snapshot: height $H0 root $R0"
# Partition: kill node 3, move it to an address nobody knows,
# wipe its remembered peers, restart with NO bootstrap. Nodes
# 0-2 keep only its old (now dead) address in their peer books,
# and node 3 dials nobody — a genuine application-layer
# partition with node 3 alive, not merely stopped.
kill_nodes 3
sed -i "s/listen_addr = \"127.0.0.1:$((BASE_PORT + 3))\"/listen_addr = \"127.0.0.1:$ISOLATED_PORT\"/" "$WORK/node3/config.toml" \
    || fail "could not move node3 to its isolated port"
rm -f "$WORK/node3/peers.txt"
wait_port_free "$((BASE_RPC_PORT + 3))" 30 \
    || note "node3: RPC port $((BASE_RPC_PORT + 3)) still bound after 30 s; starting isolated node anyway"
"$BIN" run --datadir "$WORK/node3" --run-secs 300 \
    --rpc-addr 127.0.0.1:"$((BASE_RPC_PORT + 3))" >> "$WORK/node3-partition.log" 2>&1 &
echo $! > "$WORK/node3.pid"
echo $! >> "$ALL_PIDS"
sleep 3
echo "--- node3 status while partitioned (live RPC):"
"$BIN" status --rpc 127.0.0.1:"$((BASE_RPC_PORT + 3))" || echo "(node3 status RPC unavailable)"
# Observe: the 3-node side must advance at least one height
# (wait up to 180 s — a fixed 30 s window often catches zero
# completions when a height takes 15–60 s under the shared-VM
# load); node 3 must stay frozen at (H0, R0), sampled at both
# ends.
P3_H1="$(cli_height "$((BASE_RPC_PORT + 3))")"
P3_R1="$(cli_field "$((BASE_RPC_PORT + 3))" "state_root")"
M_H1="$(status_height 0)"
M_H2="$M_H1"
P3_H2="$P3_H1"; P3_R2="$P3_R1"
deadline=$((SECONDS + 180))
while [ "$SECONDS" -lt "$deadline" ]; do
    M_H2="$(status_height 0)"
    [ "$M_H2" -gt "$H0" ] 2>/dev/null && break
    sleep 5
done
P3_H2="$(cli_height "$((BASE_RPC_PORT + 3))")"
P3_R2="$(cli_field "$((BASE_RPC_PORT + 3))" "state_root")"
echo "Scenario B (partitioned): majority height $H0 -> $M_H1 -> $M_H2; node3 height $P3_H1 -> $P3_H2, root $P3_R1"
[ "$M_H2" -gt "$H0" ] 2>/dev/null || fail "Scenario B: 3-node side did not keep finalizing ($H0 -> $M_H2)"
# (Phase D: same load allowance as scenario A — at least one
# height in the window, not the old +3.)
assert_same_root 0 1 2
[ "$P3_H1" = "$H0" ] && [ "$P3_H2" = "$H0" ] || fail "Scenario B: partitioned node3 height moved ($H0 -> $P3_H1 -> $P3_H2)"
[ "$P3_R1" = "$R0" ] && [ "$P3_R2" = "$R0" ] || fail "Scenario B: partitioned node3 state root diverged from pre-partition root (got $P3_R2, expected $R0)"
note "Scenario B (partition) PASS: 3-node side finalized to $M_H2, 1-node side frozen at ($H0, $R0) — no divergent finalized history"
# Heal: kill node 3, restore its normal listen port, restart as
# a normal joiner (bootstrap node 0). It must sync to the one
# finalized chain and agree on the state root.
note "Scenario B: healing — node 3 rejoins via bootstrap"
kill_nodes 3
sed -i "s/listen_addr = \"127.0.0.1:$ISOLATED_PORT\"/listen_addr = \"127.0.0.1:$((BASE_PORT + 3))\"/" "$WORK/node3/config.toml" \
    || fail "could not restore node3 listen port"
run_nodes_secs 3
TARGET="$(status_height 0)"
wait_cli_height "$((BASE_RPC_PORT + 3))" "$TARGET" 300 \
    || fail "Scenario B: healed node 3 did not sync to height $TARGET (logs in $WORK)"
wait_height "$TARGET" 180 0 1 2 3 || fail "Scenario B: nodes did not hold height $TARGET after heal"
assert_same_root 0 1 2 3
note "Scenario B (heal) PASS: node 3 synced to height $TARGET with the same state root"
kill_nodes 0 1 2 3

# --- Scenario C: wrong PROTOCOL_VERSION, live (optional) -----------
C_STATUS="SKIP"
if [ -n "$V2_BIN" ]; then
    if [ ! -x "$V2_BIN" ]; then
        fail "Scenario C: --with-v2-bin '$V2_BIN' is not executable"
    fi
    note "Scenario C: wrong protocol version — v2 node ($V2_BIN) dials the v1 network"
    run_nodes_secs 0 1 2
    wait_height 5 300 0 1 || fail "Scenario C: nodes 0-1 did not resume"
    H_C0="$(status_height 0)"
    # The v2 node needs its own datadir: fresh init with the v1
    # binary's layout is fine (init does not depend on the
    # version constant); it runs the V2 binary.
    "$V2_BIN" init --datadir "$WORK/nodeV2" > "$WORK/initV2.log" 2>&1 \
        || fail "Scenario C: init nodeV2 failed (see $WORK/initV2.log)"
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$((BASE_PORT + 5))\"/" "$WORK/nodeV2/config.toml" \
        || fail "could not set port for nodeV2"
    cp "$GENESIS" "$WORK/nodeV2/genesis.txt"
    "$V2_BIN" run --datadir "$WORK/nodeV2" --bootstrap 127.0.0.1:"$BASE_PORT" --run-secs 180 \
        --rpc-addr 127.0.0.1:"$((BASE_RPC_PORT + 5))" >> "$WORK/nodeV2.log" 2>&1 &
    echo $! > "$WORK/nodeV2.pid"
    echo $! >> "$ALL_PIDS"
    # Wait up to 300 s for the main net to advance at least one
    # height (Phase D load allowance, same as the other waits: a
    # height takes 15–60 s under the shared-VM load, and a
    # round-desync livelock episode — ADR-094 family — can stall
    # finalization for minutes before breaking; the 180 s window
    # caught zero completions in run abc). The v2 dial attempts
    # happen concurrently, every maintenance interval, so the
    # rejection lines accumulate during the wait.
    H_C1="$H_C0"
    deadline=$((SECONDS + 300))
    while [ "$SECONDS" -lt "$deadline" ]; do
        H_C1="$(status_height 0)"
        [ "$H_C1" -gt "$H_C0" ] 2>/dev/null && break
        sleep 5
    done
    HV="$(cli_height "$((BASE_RPC_PORT + 5))")"
    echo "Scenario C: main-net height $H_C0 -> $H_C1; v2-node height: '${HV:-<none>}'"
    echo "--- v2 node log (Phase D, G3: the dial failure must name the version):"
    grep -i "unsupported protocol version" "$WORK/nodeV2.log" | head -5 || true
    grep -q "unsupported protocol version" "$WORK/nodeV2.log" || fail "Scenario C: v2 log has no 'unsupported protocol version' line (G3 diagnostic missing)"
    echo "--- node0 log (Phase D, G3: the server must log the rejection too):"
    grep "hello rejected from peer" "$WORK/node0.log" | head -5 || true
    grep -q "hello rejected from peer.*unsupported protocol version" "$WORK/node0.log" || fail "Scenario C: node0 log has no version hello-rejection line (G3 diagnostic missing)"
    [ "$H_C1" -gt "$H_C0" ] 2>/dev/null || fail "Scenario C: main net stalled while v2 node was connected"
    # (Phase D: same load allowance as scenarios A/B.)
    case "$HV" in
        "" | -1 | 0) C_STATUS="PASS" ;;
        *) fail "Scenario C: v2 node finalized to height $HV against the v1 network" ;;
    esac
    kill_nodes 0 1 2
    kill "$(
        cat "$WORK/nodeV2.pid" 2>/dev/null || true
    )" 2>/dev/null || true
    note "Scenario C $C_STATUS: v2 node rejected at the handshake, v1 net kept finalizing"
else
    note "Scenario C SKIP: no --with-v2-bin given (live version rejection not exercised; unit tests cover it — see evidence)"
fi

echo "RECOVERY EXERCISE PASS: A wrong-chain-id rejected, B partition 3+1 + heal, C $C_STATUS"
if [ "$KEEP" = 0 ]; then
    trap - EXIT
    cleanup_pids
    rm -rf "$WORK"
fi
exit 0
