#!/usr/bin/env bash
# SICASH fork-tooling end-to-end exercise (Phase D, W1 — G4, ADR-095).
#
# Exercises the full fork procedure on a LOCAL testnet only:
#   1. A 4-node source chain finalizes to height 6 (4 nodes, like
#      local-testnet.sh Phase A: quorum is 3 of 4, so one node may
#      lag. A 2-node chain needs 2-of-2 votes every height and
#      finalizes ~30 s/height on this VM — measured 2026-12-01).
#   2. Both nodes stop; export the state at finalized height 5
#      from node 0 (`export-state`).
#   3. Build a fork genesis with a NEW chain id from the snapshot
#      (`make-fork-genesis`) — and confirm building with the
#      SOURCE chain id is refused.
#   4. Verify the fork genesis against the exported state root,
#      with and without the snapshot (`verify-fork-genesis`) —
#      and confirm a wrong expected root is rejected.
#   5. Init 4 FRESH nodes on the fork genesis (fresh data dirs,
#      never the source dirs) and run them: they must finalize,
#      agree on the state root, and node 0's balance must equal
#      the balance recorded in the snapshot at export height.
#
# Nothing here touches a live chain: all ports are localhost-only
# (9633+/9743+), all chain ids are local-only, and no node ever
# dials an external peer.
#
# Usage: scripts/fork-testnet.sh [--keep]
#   --keep: do not delete the temp directory on success (for
#   debugging). On failure the directory is always kept and its
#   path is printed.
#
# Exit 0 on PASS, 1 on FAIL. All node output goes to per-node
# logs under the temp directory.

set -u
KEEP=0
if [ "${1:-}" = "--keep" ]; then KEEP=1; fi

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release/sicash-node"
WORK="/tmp/sicash-fork-testnet-$$"
BASE_PORT=9633
BASE_RPC_PORT=9743
# Local-only chain ids (never a live chain id).
SRC_CHAIN_ID_DEC="$(python3 -c 'print(0x53494341534800F0)')"
FORK_CHAIN_ID_DEC="$(python3 -c 'print(0x53494341534800F1)')"
FUND=1000000
STAKE=100
EXPORT_HEIGHT=5
SRC_UNTIL=6
FORK_UNTIL=3

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

note "building sicash-node (release)"
(cd "$ROOT" && cargo build --release --bin sicash-node -q) || fail "cargo build failed"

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

addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/$1/status.json'))['height'])" 2>/dev/null || echo -1
}
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
}
# wait_height <dir...> <target> <timeout_secs>
wait_height() {
    local target="$1"; shift
    local timeout="$1"; shift
    local deadline=$((SECONDS + timeout))
    while [ "$SECONDS" -lt "$deadline" ]; do
        local ok=1
        for d in "$@"; do
            h="$(status_height "$d")"
            if [ "$h" -lt "$target" ] 2>/dev/null; then ok=0; break; fi
        done
        [ "$ok" = 1 ] && return 0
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
# snapshot_balance <snapshot-file> <address-hex>: balance of the
# address in the snapshot's canonical state bytes, parsed
# independently (python, not the node binary): first u32 = account
# count, then per account address(32) || balance(u128 BE) ||
# nonce(u64 BE) = 56 bytes each, in address order.
snapshot_balance() {
    python3 - "$1" "$2" <<'PYEOF'
import sys
text = open(sys.argv[1]).read()
state_hex = [l.split("=", 1)[1].strip() for l in text.splitlines() if l.startswith("state = ")][0]
raw = bytes.fromhex(state_hex)
n = int.from_bytes(raw[0:4], "big")
want = bytes.fromhex(sys.argv[2])
off = 4
for _ in range(n):
    addr, bal = raw[off:off+32], int.from_bytes(raw[off+32:off+48], "big")
    if addr == want:
        print(bal)
        sys.exit(0)
    off += 56
print("NOT-FOUND")
sys.exit(1)
PYEOF
}
# snapshot_root <snapshot-file>: the recorded state root.
snapshot_root() {
    grep '^state_root = ' "$1" | sed 's/^state_root = //'
}

# --- source chain: init 4 nodes, shared genesis -------------------
note "initializing source chain (chain $SRC_CHAIN_ID_DEC), 4 nodes"
for i in 0 1 2 3; do
    d="$WORK/src$i"
    "$BIN" init --datadir "$d" --chain-id "$SRC_CHAIN_ID_DEC" > "$WORK/src-init$i.log" 2>&1 \
        || fail "init src$i failed (see $WORK/src-init$i.log)"
    port=$((BASE_PORT + i))
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$port\"/" "$d/config.toml" \
        || fail "could not set port for src$i"
done
GENESIS="$WORK/src-genesis.txt"
{
    echo "# SICASH fork-testnet source genesis (valueless test funds only)."
    echo "chain_id = $SRC_CHAIN_ID_DEC"
    for i in 0 1 2 3; do
        pub="$(tr -d '\n' < "$WORK/src$i/node_key.pub")"
        addr="$(addr_of_pub "$pub")"
        echo "fund $addr $FUND"
        echo "validator $pub $STAKE"
    done
} > "$GENESIS"
for i in 0 1 2 3; do cp "$GENESIS" "$WORK/src$i/genesis.txt"; done

note "source chain: 4 nodes finalize to height $SRC_UNTIL"
for i in 0 1 2 3; do
    args="--datadir $WORK/src$i --until-height $SRC_UNTIL --run-secs 240 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + i))"
    if [ "$i" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT"; fi
    # shellcheck disable=SC2086
    "$BIN" run $args >> "$WORK/src$i.log" 2>&1 &
    echo $! > "$WORK/src$i.pid"; echo $! >> "$ALL_PIDS"
done
wait_height "$SRC_UNTIL" 300 src0 src1 src2 src3 || fail "source nodes did not reach height $SRC_UNTIL (logs in $WORK)"
wait_pids 60 "$WORK/src0.pid" "$WORK/src1.pid" "$WORK/src2.pid" "$WORK/src3.pid" || fail "source nodes did not exit after height $SRC_UNTIL"
for pf in "$WORK/src0.pid" "$WORK/src1.pid" "$WORK/src2.pid" "$WORK/src3.pid"; do
    wait "$(cat "$pf")" 2>/dev/null || fail "source node pid $(cat "$pf") exited nonzero"
done
r0="$(status_root src0)"; r1="$(status_root src1)"; r2="$(status_root src2)"; r3="$(status_root src3)"
[ "$r0" = "$r1" ] && [ "$r0" = "$r2" ] && [ "$r0" = "$r3" ] || fail "source nodes disagree on state root: $r0 $r1 $r2 $r3"
note "source chain PASS (height $SRC_UNTIL, root $r0)"
SRC0_ADDR="$(addr_of_pub "$(tr -d '\n' < "$WORK/src0/node_key.pub")")"

# --- export --------------------------------------------------------
note "exporting state at finalized height $EXPORT_HEIGHT from stopped node src0"
"$BIN" export-state --datadir "$WORK/src0" --height "$EXPORT_HEIGHT" --out "$WORK/snapshot.txt" > "$WORK/export.log" 2>&1 \
    || fail "export-state failed (see $WORK/export.log)"
cat "$WORK/export.log"
EXPORT_ROOT="$(snapshot_root "$WORK/snapshot.txt")"
note "exported root: $EXPORT_ROOT"
# Export must refuse a height beyond the tip.
if "$BIN" export-state --datadir "$WORK/src0" --height 999 --out "$WORK/snapshot-bad.txt" > "$WORK/export-bad.log" 2>&1; then
    fail "export-state accepted height 999 beyond the tip"
fi
note "export-state correctly refused height 999"

# --- build the fork genesis ---------------------------------------
note "building fork genesis (chain $FORK_CHAIN_ID_DEC)"
"$BIN" make-fork-genesis --snapshot "$WORK/snapshot.txt" --chain-id "$FORK_CHAIN_ID_DEC" --out "$WORK/fork-genesis.txt" > "$WORK/make.log" 2>&1 \
    || fail "make-fork-genesis failed (see $WORK/make.log)"
cat "$WORK/make.log"
# Building with the SOURCE chain id must be refused.
if "$BIN" make-fork-genesis --snapshot "$WORK/snapshot.txt" --chain-id "$SRC_CHAIN_ID_DEC" --out "$WORK/fork-genesis-bad.txt" > "$WORK/make-bad.log" 2>&1; then
    fail "make-fork-genesis accepted the source chain id"
fi
note "make-fork-genesis correctly refused the source chain id"

# --- verify --------------------------------------------------------
note "verifying fork genesis against the exported root"
"$BIN" verify-fork-genesis --genesis "$WORK/fork-genesis.txt" --state-root "$EXPORT_ROOT" --snapshot "$WORK/snapshot.txt" > "$WORK/verify.log" 2>&1 \
    || fail "verify-fork-genesis failed (see $WORK/verify.log)"
cat "$WORK/verify.log"
"$BIN" verify-fork-genesis --genesis "$WORK/fork-genesis.txt" --state-root "$EXPORT_ROOT" > "$WORK/verify-noroot.log" 2>&1 \
    || fail "verify-fork-genesis (root-only) failed"
# A wrong expected root must be rejected.
if "$BIN" verify-fork-genesis --genesis "$WORK/fork-genesis.txt" --state-root "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee" --snapshot "$WORK/snapshot.txt" > "$WORK/verify-bad.log" 2>&1; then
    fail "verify-fork-genesis accepted a wrong state root"
fi
note "verify-fork-genesis correctly rejected a wrong root"

# --- fork chain: fresh nodes on the fork genesis -------------------
SRC0_BAL="$(snapshot_balance "$WORK/snapshot.txt" "$SRC0_ADDR")" \
    || fail "could not read src0 balance from the snapshot"
note "src0 balance in snapshot at height $EXPORT_HEIGHT: $SRC0_BAL"
note "initializing fork chain (chain $FORK_CHAIN_ID_DEC), 4 FRESH nodes"
for i in 0 1 2 3; do
    d="$WORK/fork$i"
    "$BIN" init --datadir "$d" --chain-id "$FORK_CHAIN_ID_DEC" --genesis "$WORK/fork-genesis.txt" > "$WORK/fork-init$i.log" 2>&1 \
        || fail "init fork$i failed (see $WORK/fork-init$i.log)"
    port=$((BASE_PORT + 10 + i))
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$port\"/" "$d/config.toml" \
        || fail "could not set port for fork$i"
done
# The fork nodes use the SAME node keys as the source nodes (their
# validator identities carry over in the snapshot); only the data
# dirs, ports, chain id, and genesis are new.
for i in 0 1 2 3; do
    cp "$WORK/src$i/node_key" "$WORK/fork$i/node_key"
    cp "$WORK/src$i/node_key.pub" "$WORK/fork$i/node_key.pub"
done
note "fork chain: 4 nodes finalize to height $FORK_UNTIL"
for i in 0 1 2 3; do
    args="--datadir $WORK/fork$i --until-height $FORK_UNTIL --run-secs 240 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + 10 + i))"
    if [ "$i" != 0 ]; then args="$args --bootstrap 127.0.0.1:$((BASE_PORT + 10))"; fi
    # shellcheck disable=SC2086
    "$BIN" run $args >> "$WORK/fork$i.log" 2>&1 &
    echo $! > "$WORK/fork$i.pid"; echo $! >> "$ALL_PIDS"
done
wait_height "$FORK_UNTIL" 300 fork0 fork1 fork2 fork3 || fail "fork nodes did not reach height $FORK_UNTIL (logs in $WORK)"
wait_pids 60 "$WORK/fork0.pid" "$WORK/fork1.pid" "$WORK/fork2.pid" "$WORK/fork3.pid" || fail "fork nodes did not exit after height $FORK_UNTIL"
for pf in "$WORK/fork0.pid" "$WORK/fork1.pid" "$WORK/fork2.pid" "$WORK/fork3.pid"; do
    wait "$(cat "$pf")" 2>/dev/null || fail "fork node pid $(cat "$pf") exited nonzero"
done
fr0="$(status_root fork0)"; fr1="$(status_root fork1)"; fr2="$(status_root fork2)"; fr3="$(status_root fork3)"
[ "$fr0" = "$fr1" ] && [ "$fr0" = "$fr2" ] && [ "$fr0" = "$fr3" ] || fail "fork nodes disagree on state root: $fr0 $fr1 $fr2 $fr3"
note "fork chain PASS (height $FORK_UNTIL, all agree, root $fr0)"
# Fork node 0's balance must equal the snapshot balance. The fork
# nodes have exited, so read it from the fork node's own replay:
# export the fork state at its tip and read the balance from that
# snapshot. (PoW block rewards auto-bond, so the SPENDABLE balance
# is unchanged: rewards land in bonded stake, not in balance.)
# NOTE: status.json height N means N blocks finalized (heights
# 0..N-1), so the tip block height is FORK_UNTIL-1, not FORK_UNTIL.
"$BIN" export-state --datadir "$WORK/fork0" --height "$((FORK_UNTIL - 1))" --out "$WORK/fork-snapshot.txt" > "$WORK/fork-export.log" 2>&1 \
    || fail "export-state on the fork node failed (see $WORK/fork-export.log)"
FORK0_BAL="$(snapshot_balance "$WORK/fork-snapshot.txt" "$SRC0_ADDR")" \
    || fail "could not read fork0 balance from the fork snapshot"
[ "$FORK0_BAL" = "$SRC0_BAL" ] || fail "fork node0 balance $FORK0_BAL != snapshot balance $SRC0_BAL (PoW rewards auto-bond, so spendable balance must be unchanged)"
note "fork node0 balance matches the snapshot: $FORK0_BAL"

if [ "$KEEP" = 0 ]; then
    trap - EXIT
    cleanup_pids
    rm -rf "$WORK"
fi
echo "FORK-TESTNET PASS: export h$EXPORT_HEIGHT root $EXPORT_ROOT -> fork chain $FORK_CHAIN_ID_DEC, nodes agree, balances match"
