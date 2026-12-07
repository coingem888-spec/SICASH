#!/usr/bin/env bash
# SICASH Phase 13 testnet (mining-mode state machine + live
# transition + PoW block reward wiring, ADR-089).
#
# Starts 4 real node processes on localhost (distinct ports, data
# dirs, and keys) with a shared TEST genesis whose parameters are
# shortened so the Phase 13 mechanisms turn over inside one run:
#   param epoch-length-blocks 60       (an epoch is 60 blocks, not 1,440)
#     Epoch 0 must last long enough IN WALL TIME for the agent
#     pipeline to land a point in it: create -> solve a
#     hash-puzzle (~10 s) -> submit claim -> the OTHER agent
#     verifies (~11 s) takes ~21 s, while blocks finalize at
#     ~1.5/s — a 20-block epoch lasts only ~17 s, so the first
#     point lands in epoch 1 about half the time (observed:
#     M3 passed 1/2 runs) and the split pool is never
#     exercised. 60 blocks last ~50 s, a ~2.5x margin.
#   param halving-interval-epochs 730  (no halving interference)
#   param transition-stake-threshold 100 (S, decided value 100,000)
#   param transition-height 200        (H, decided value 43,200)
# This is a TEST-ONLY chain: the values are not the decided mainnet
# values and the chain id is a test id. The mechanisms exercised
# are the same code paths as the protocol values.
#
# Genesis: 4 nodes, stake 10 each (total bonded 40 < S = 100, so
# mining must trigger the transition — if genesis bonded were
# already >= S, the transition would fire at height 0 with no
# mining at all). Only node 0 mines; nodes 1-3 run `run --no-mine`
# (W3's flag). Deterministic single-miner assertions; multi-miner
# proposal races are covered by W2's engine test, not this script.
#
# Expected flow (asserted at every step): the miner earns 5/block
# (ADR-089) -> total bonded 40 + 5k -> trigger at height 12
# (40 + 5x12 = 100): blocks 0-11 PoW, block 12 the first PoS
# block, transition_height = 12.
#
# Asserts:
#   Phase M1 (mining): the miner's bonded stake grows by exactly
#             5 per mined block (node 0 bonded 10 -> 70 after the
#             12 PoW blocks; total bonded 40 -> 100), live samples
#             of bonded_stake_total stay on the 40 + 5k ladder, and
#             the chain-log headers for heights 0-11 carry the DAA
#             target for their height (maximum target while D < 2
#             — see the header-check note below) while heights
#             >= 12 carry nonce 0 / target FF.
#   Phase M2 (transition): `status` shows mode `pos` +
#             transition_height 12 + block_reward 0 after height
#             12 (checked live during the run when possible, and
#             authoritatively on the replay node); PoS blocks keep
#             finalizing to the target height.
#   Phase M3 (replay of node 1, deterministic): the exact
#             per-epoch split + settlement + burn balance model.
#             From the agents' per-epoch points (get_points) the
#             script computes, in Python, the expected spendable
#             balance of each agent at the exit height:
#               expected = AGENT_FUND
#                 + sum over settled epochs e<=3 of
#                   distribute(pool(e), points(e))[agent]
#                 - 500 * sum over epochs 4..5 of points(agent, e)
#             where pool(e) = 14,384 - 5 * pow_blocks(e) (halving
#             730: no halving before epoch 730) and
#             pow_blocks(e) = heights h in epoch e with
#             h < transition_height (12 for epoch 0, 0 after).
#             Epoch 0's point pool is 14,384 - 5x12 = 14,324.
#             The actual balance must equal it EXACTLY. That one
#             equality proves, together: the ADR-089 split
#             (reward taken from the daily pool), settlement at
#             e+3, the burn suspension in epochs 0-3 and the burn
#             charge of 500/solution from epoch 4, capped by
#             balance. The script also asserts the split term is
#             really exercised (points earned in epoch 0) and the
#             burn term is non-zero (points earned in epochs >= 4).
#             Exit height 361 means the last applied block is
#             height 360 (epoch 6): epochs 0-5 are complete, so
#             epochs 0-3 have settled (e+3 <= 6) and burns in
#             epochs 4-5 have been charged.
#   Phase M4 (restart persistence): after the transition, node 3
#             is restarted alone (same datadir, `run` again) and
#             must resume in PoS mode with transition height 12
#             and the same state root as its peers, without
#             advancing (10/100 stake cannot finalize alone).
#
# Contract fields this script depends on (Phase 13 design
# contract SS6/SS7 — if the binary predates them, the script
# FAILS loudly naming the missing field instead of guessing):
#   - `run --no-mine` (W3): mining off, node still validates/votes.
#   - `node_status` / CLI `status` carry `mode` (pow/pos),
#     `transition_height` (first PoS height, or none), and
#     `block_reward` (5 in PoW mode, 0 in PoS mode) for the
#     current height. NOTE: the pre-existing CLI line
#     `transition_height_H` is the H THRESHOLD (200 here), not
#     the fired height — do not confuse them.
#   - Block header layout: W1 adds `proposer_pubkey` (32 bytes)
#     after `proposer`, before `nonce` (196 -> 228 bytes). The
#     chain-log parser below auto-detects 228 vs 196 by which
#     layout makes heights >= 12 parse as nonce 0 / target FF
#     and heights 0-11 carry exactly the DAA target for their
#     height (see the header-check note); if neither layout
#     fits, it fails and prints both parses.
#
# Supply reconciliation (scripts/supply-reconcile.sh): its
# equation does NOT account for issuance — point-settlement
# minting (pre-existing since Phase 12: settle_epoch_rewards
# credits balances with no debit) nor PoW block-reward issuance
# (Phase 13: 5/block auto-bonded, 60 total here). So the script
# does NOT expect `SUPPLY OK` as-is; it expects exactly
#   excess = settled point-pool mints + block-reward total
# with --burns set to the exact burn total from the M3 model,
# and FAILS if the excess differs by even 1. The block reward
# is pool-funded (epoch 0's point pool is 60 smaller), so the
# net new supply vs full-pool settlement is zero — the 60
# moves from future point payouts into bonded stake — but the
# reconcile script still cannot close without the two mint
# terms, and this script states that instead of fudging it.
#
# Usage: scripts/phase13-testnet.sh [--keep]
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
WORK="/tmp/sicash-phase13-$$"
NODES=4
BASE_PORT=9333
BASE_RPC_PORT=9443
# Test chain id (next after Phase 12's 0x...0012). Test-only,
# never a mainnet value.
CHAIN_ID_DEC="$(python3 -c 'print(0x5349434153480013)')"
FUND=1000000
AGENT_FUND=1000
STAKE=10
# TEST-ONLY parameters (decided values are 1,440 / 730 /
# 100,000 / 43,200).
EPOCH_BLOCKS=60
HALVING_INTERVAL=730
TRANSITION_S=100
TRANSITION_H=200
# Expected transition (contract SS7): 40 + 5k = 100 at k = 12.
EXPECTED_TRANSITION_HEIGHT=12
POW_BLOCK_REWARD=5
# Exit height: the status height is one past the last applied
# block, so 361 means the last applied block is height 360
# (epoch 6). Epochs 0-5 are complete, so epochs 0-3 have settled
# (e+3 <= 6) and burns in epochs 4-5 have been charged.
TARGET_HEIGHT=361
RUN_SECS=600
AGENT_NODES="0 1"
ALL_PIDS=""
PHASE13_OK=0

fail() { echo "FAIL: $*" >&2; echo "work dir kept at: $WORK" >&2; exit 1; }
note() { echo "== $*"; }

cleanup() {
    # Kill any nodes still running (a failing run leaves them up).
    if [ -n "$ALL_PIDS" ] && [ -f "$ALL_PIDS" ]; then
        while read -r pid; do kill "$pid" 2>/dev/null || true; done < "$ALL_PIDS"
    fi
    # Keep the work dir on failure (for debugging) and with --keep;
    # remove it only on success without --keep.
    if [ "$KEEP" = 0 ] && [ "$PHASE13_OK" = 1 ]; then rm -rf "$WORK"; fi
}
trap cleanup EXIT

# Build the binary first (fails fast if the code does not compile).
# The work dir is created before the build so the fail path
# always exists (the build log is captured by the caller).
mkdir -p "$WORK"
ALL_PIDS="$WORK/all.pids"
: > "$ALL_PIDS"
note "building sicash-node"
(cd "$ROOT" && cargo build --bin sicash-node -q) || fail "cargo build failed"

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
    echo "# SICASH Phase 13 testnet genesis (valueless test funds only)."
    echo "# TEST-ONLY parameters: epoch 20 blocks, halving 730,"
    echo "# S = 100, H = 200, 4 validators bonded 10 each (total 40 < S)."
    echo "# Decided values are 1,440 / 730 / 100,000 / 43,200; do not"
    echo "# use this genesis for anything but the Phase 13 test."
    echo "chain_id = $CHAIN_ID_DEC"
    echo "param epoch-length-blocks $EPOCH_BLOCKS"
    echo "param halving-interval-epochs $HALVING_INTERVAL"
    echo "param transition-stake-threshold $TRANSITION_S"
    echo "param transition-height $TRANSITION_H"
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
note "genesis written ($GENESIS) — TEST params: epoch $EPOCH_BLOCKS blocks, halving $HALVING_INTERVAL, S $TRANSITION_S, H $TRANSITION_H, stake $STAKE x4 (total bonded 40 < S)"

# --- helpers -------------------------------------------------------
# status_height <node>: finalized height from status.json (or -1).
status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}
# status_root <node>: state root from status.json (or "?").
status_root() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['state_root'])" 2>/dev/null || echo "?"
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
# rpc_status_field <port> <key>: one field from node_status, or
# empty when the RPC is unreachable or the field is absent.
rpc_status_field() {
    rpc "$1" node_status "{}" | python3 -c "import json,sys; d=json.load(sys.stdin); r=d.get('result') or {}; v=r.get('$2'); print('' if v is None else v)" 2>/dev/null || true
}
agent_addr() { # agent_addr <node> -> the node's agent address
    apub="$(tr -d '\n' < "$WORK/node$1/agent_key.pub")"
    addr_of_pub "$apub"
}
node_addr() { # node_addr <node> -> the node's own (validator) address
    pub="$(tr -d '\n' < "$WORK/node$1/node_key.pub")"
    addr_of_pub "$pub"
}
# cli_status_field <port> <key>: one plain-text field from `status`.
cli_status_field() {
    "$BIN" status --rpc "127.0.0.1:$1" 2>/dev/null | awk -F': ' -v k="$2" '$1 == k {print $2; exit}'
}
# cli_status_all <port>: the full `status` output (for diagnostics
# when a contract field is missing).
cli_status_all() {
    "$BIN" status --rpc "127.0.0.1:$1" 2>&1 || true
}
# validator_bonded <port> <address>: bonded stake, or empty.
validator_bonded() {
    "$BIN" validator --rpc "127.0.0.1:$1" --address "$2" 2>/dev/null | awk -F': ' '$1 == "bonded_stake" {print $2; exit}'
}
# mode_is_pos <value>: the contract (SS1/SS6) calls the post-
# transition mode Pos; accept the exact value `pos` (case- and
# punctuation-insensitive, so `PoS` also passes) and, as a
# fallback, `transitioned` — but print the raw value, so a
# non-`pos` spelling stays visible to the coordinator.
mode_is_pos() {
    local norm
    norm="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -cd '[:alpha:]')"
    [ "$norm" = "pos" ] || [ "$norm" = "transitioned" ]
}
# check_mode_fields <port> <label>: assert the contract SS6
# status fields (mode pos, transition_height 12, block_reward 0)
# against a live RPC. Fails naming the exact missing field.
check_mode_fields() {
    local port="$1" label="$2"
    local mode th br
    mode="$(cli_status_field "$port" mode)"
    [ -n "$mode" ] || fail "$label: CLI status has no 'mode' field (contract SS6; W3 not landed?) — full status:$(cli_status_all "$port" | sed 's/^/    /')"
    th="$(cli_status_field "$port" transition_height)"
    [ -n "$th" ] || fail "$label: CLI status has no 'transition_height' field (contract SS6; W3 not landed?) — note the pre-existing 'transition_height_H' line is the H THRESHOLD ($TRANSITION_H), not the fired height — full status:$(cli_status_all "$port" | sed 's/^/    /')"
    br="$(cli_status_field "$port" block_reward)"
    [ -n "$br" ] || fail "$label: CLI status has no 'block_reward' field (contract SS6; W3 not landed?) — full status:$(cli_status_all "$port" | sed 's/^/    /')"
    echo "$label: mode='$mode' transition_height='$th' block_reward='$br'"
    mode_is_pos "$mode" || fail "$label: mode is '$mode', expected 'pos' after the transition"
    [ "$th" = "$EXPECTED_TRANSITION_HEIGHT" ] || fail "$label: transition_height is '$th', expected $EXPECTED_TRANSITION_HEIGHT"
    [ "$br" = "0" ] || fail "$label: block_reward is '$br' at a PoS height, expected 0 (ADR-089: reward stops at the transition)"
}

# --- preflight: does this binary support `run --no-mine`? --------
# W3's flag. If it is not accepted the main run cannot be
# deterministic (4 simultaneous miners would fork every height
# at D~1), so fail fast here with the exact cause instead of
# failing mysteriously mid-run.
note "preflight: checking this binary accepts 'run --no-mine' (Phase 13, W3)"
timeout 60 "$BIN" run --datadir "$WORK/node1" --no-mine --run-secs 1 --rpc-addr "127.0.0.1:9499" --until-height 0 > "$WORK/preflight.log" 2>&1
code=$?
[ "$code" = 0 ] || fail "preflight: this binary does not accept 'run --no-mine' (exit $code; see $WORK/preflight.log — look for an unknown-flag/usage error) — the Phase 13 mining loop (W3) has not landed; cannot run this script against this binary"
note "preflight PASS: 'run --no-mine' accepted"

# --- Phase M1: mining produces blocks, bonded grows 5/block ------
# Only node 0 mines. Nodes 1-3 run --no-mine. While the run
# proceeds, sample (height, bonded_stake_total) every ~2 s so
# the 5/block ladder is observed live, not just at the end.
note "Phase M1: node 0 mines, nodes 1-3 run --no-mine; target height $TARGET_HEIGHT (run budget ${RUN_SECS}s)"
SAMPLES="$WORK/bonded-samples.txt"
: > "$SAMPLES"
M2_LIVE="$WORK/m2-live.txt"
: > "$M2_LIVE"
run_nodes() { # run_nodes <until-height> <node...>: start the listed nodes
    local until="$1"; shift
    for n in "$@"; do
        local args="--datadir $WORK/node$n --until-height $until --run-secs $RUN_SECS --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + n))"
        if [ "$n" != 0 ]; then args="$args --bootstrap 127.0.0.1:$BASE_PORT --no-mine"; fi
        for a in $AGENT_NODES; do if [ "$a" = "$n" ]; then args="$args --agent"; fi; done
        # shellcheck disable=SC2086
        "$BIN" run $args >> "$WORK/node$n.log" 2>&1 &
        echo $! > "$WORK/node$n.pid"
        echo $! >> "$ALL_PIDS"
    done
}
# wait_main <target> <timeout_secs>: wait until every node reaches
# <target>, sampling bonded stake and capturing the live M2
# status once height >= 13. Returns 1 on timeout.
wait_main() {
    local target="$1" timeout="$2"
    local deadline=$((SECONDS + timeout))
    local m2_done=0
    while [ "$SECONDS" -lt "$deadline" ]; do
        local ok=1
        for n in 0 1 2 3; do
            h="$(status_height "$n")"
            if [ "$h" -lt "$target" ] 2>/dev/null; then ok=0; break; fi
        done
        # Sample bonded stake from node 0's RPC (one call gives
        # height + bonded total). A sample is best-effort: the
        # node may be briefly unreachable between polls.
        rpc "$BASE_RPC_PORT" node_status "{}" 2>/dev/null | python3 -c "
import json,sys
try:
    d = json.load(sys.stdin)
    r = d.get('result') or {}
    print(f\"{r.get('height', -1)} {r.get('bonded_stake_total', '?')}\")
except Exception:
    pass
" >> "$SAMPLES" 2>/dev/null || true
        # Live M2 capture, once, as soon as we are past the
        # transition height: mode/transition/reward from the
        # still-running node 0.
        if [ "$m2_done" = 0 ]; then
            h0="$(status_height 0)"
            if [ "$h0" -ge 13 ] 2>/dev/null; then
                {
                    echo "live at height $h0:"
                    cli_status_all "$BASE_RPC_PORT" | grep -E '^(mode|transition_height|block_reward|bonded_stake_total): ' || echo "(mode/transition/block_reward lines absent from live status)"
                } >> "$M2_LIVE" 2>/dev/null || true
                m2_done=1
            fi
        fi
        [ "$ok" = 1 ] && return 0
        sleep 2
    done
    return 1
}
run_nodes "$TARGET_HEIGHT" 0 1 2 3
# Fail fast if a node died on startup (e.g. a rejected flag).
sleep 3
for n in 0 1 2 3; do
    pid_done "$(cat "$WORK/node$n.pid")" && fail "Phase M1: node$n exited during startup (see $WORK/node$n.log)"
done
wait_main "$TARGET_HEIGHT" "$RUN_SECS" || fail "Phase M1: nodes did not reach height $TARGET_HEIGHT within ${RUN_SECS}s (last heights: 0=$(status_height 0) 1=$(status_height 1) 2=$(status_height 2) 3=$(status_height 3); see $WORK/node*.log)"
assert_same_root 0 1 2 3
echo "final height $(status_height 0), state root $(status_root 0)"
note "Phase M1 (live): all 4 nodes reached height $TARGET_HEIGHT and agree on the state root"
if [ -s "$M2_LIVE" ]; then echo "live M2 capture:"; sed 's/^/  /' "$M2_LIVE"; else echo "live M2 capture: nodes exited before the live poll (deferred to the replay check)"; fi
wait_pids 60 "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid" \
    || fail "Phase M1: nodes did not exit after reaching height $TARGET_HEIGHT"
check_exit_zero "$WORK/node0.pid" "$WORK/node1.pid" "$WORK/node2.pid" "$WORK/node3.pid"
note "Phase M1 (live): nodes exited cleanly"
# The end-of-run state root, for the M4 restart comparison.
ROOT_END="$(status_root 0)"
echo "$ROOT_END" > "$WORK/root-end.txt"
note "end-of-run state root: $ROOT_END"

# --- M1 (continued): bonded ladder + chain-log headers ------------
# (a) Live samples: every observed bonded total must sit on the
# 40 + 5k ladder (40, 45, ..., 100) and 100 must be observed.
note "Phase M1: checking the bonded-stake ladder from live samples"
python3 - "$SAMPLES" <<'PYEOF' || fail "Phase M1: bonded-stake ladder check failed (see above)"
import sys
seen = set()
for line in open(sys.argv[1]):
    parts = line.split()
    if len(parts) != 2:
        continue
    try:
        bonded = int(parts[1])
    except ValueError:
        continue
    seen.add(bonded)
print(f"observed bonded totals: {sorted(seen)}")
assert seen, "no bonded_stake_total samples were captured during the run"
for b in sorted(seen):
    assert 40 <= b <= 100 and (b - 40) % 5 == 0, (
        f"bonded total {b} is not on the 40 + 5k ladder — the miner did not earn exactly 5/block")
assert 100 in seen, "bonded total never reached 100 during the run — the transition trigger was never armed"
print("Phase M1 ladder: all samples on 40 + 5k, 100 observed")
PYEOF
# (b) Chain-log headers (node 0): heights < 12 PoW-form,
# heights >= 12 PoS-form (nonce 0, target FF). Header layout
# auto-detection: W1's 228-byte header (proposer_pubkey
# added) vs the Phase 12 196-byte header.
#
# What "PoW-form" means here (integration fix, 2026-11-30):
# the DAA target for the height, recomputed from the logged
# timestamps — NOT "nonce != 0 and target != FF". The old
# check required that, and it can NEVER pass on this testnet:
# ASERT-20m with power-of-two targets (ADR-083) keeps the
# MAXIMUM target while D_real < 2, i.e. for the first ~20
# blocks of a fast chain (earliness ~59 s/block needs
# delta = 1,200 s to double D once) — and this testnet's
# whole PoW phase is 12 blocks. At the maximum target any
# hash passes, so nonce 0 IS a valid mined solution there
# (the miner scans from 0 and the first candidate wins).
# Solution validity itself is proven by the nodes, not this
# script: the engine verifies every proposal's PoW with the
# RandomX light verifier on receipt (BadPow rejects) and
# the 4 nodes agreed on the state root — a bad solution
# never finalizes. The M1 bonded ladder (40 + 5k) proves
# the 12 PoW blocks earned rewards in PoW mode.
note "Phase M1/M2: checking chain-log headers (PoW below 12, PoS at/above 12)"
python3 - "$WORK/node0/chain.log" "$CHAIN_ID_DEC" "$EXPECTED_TRANSITION_HEIGHT" "$TARGET_HEIGHT" <<'PYEOF' || fail "Phase M1/M2: chain-log header check failed (see above)"
import struct, sys

path, chain_id, transition, target = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
data = open(path, "rb").read()
# Records: u32 BE len || FinalizedBlock; the block is the first
# put_bytes field (u32 BE len || Block bytes); the header is the
# first bytes of the block.
records = []
off = 0
while off < len(data):
    if len(data) - off < 4:
        break
    (rlen,) = struct.unpack_from(">I", data, off)
    off += 4
    payload = data[off:off + rlen]
    off += rlen
    if len(payload) < 4:
        continue
    (blen,) = struct.unpack_from(">I", payload, 0)
    block = payload[4:4 + blen]
    records.append(block)

def parse(block, hlen):
    # Header: version u32, chain_id u64, height u64, prev 32,
    # tx_root 32, state_root 32, timestamp u64, proposer 32,
    # [proposer_pubkey 32 if hlen == 228], nonce u64, target 32.
    if len(block) < hlen:
        return None
    (ver,) = struct.unpack_from(">I", block, 0)
    (cid,) = struct.unpack_from(">Q", block, 4)
    (h,) = struct.unpack_from(">Q", block, 12)
    (ts,) = struct.unpack_from(">Q", block, 116)
    nonce_off = hlen - 40
    (nonce,) = struct.unpack_from(">Q", block, nonce_off)
    tgt = block[hlen - 32:hlen]
    return ver, cid, h, ts, nonce, tgt

FF = b"\xff" * 32
# Expected DAA target for a PoW height h (Phase 12, ADR-083):
# ASERT-20m anchored at the height-0 timestamp, power-of-two
# targets. Integer mirror of `asert_next_difficulty` +
# `target_from_difficulty`: delta = (h-1)*60 - (ts_parent -
# ts_genesis); k = floor(log2(D_real)) = (delta*65536//1200)
# // 65536; k <= 0 -> max target, else 2^(256-k). (Exact
# except within Q64.64 rounding of a power-of-two boundary;
# this run's PoW window sits at delta <= 587, far from any
# boundary, so the check is exact here.)
def expected_daa_target(by_height, h):
    if h == 0:
        return FF
    genesis_ts = by_height[0][3]
    parent = by_height[h - 1]
    delta = (h - 1) * 60 - (parent[3] - genesis_ts)
    k = (delta * 65536 // 1200) // 65536
    if k <= 0:
        return FF
    return (1 << (256 - k)).to_bytes(32, "big")

for hlen in (228, 196):
    parsed = [parse(b, hlen) for b in records]
    if any(p is None for p in parsed):
        continue
    if any(p[1] != chain_id for p in parsed):
        continue
    heights = [p[2] for p in parsed]
    if heights != sorted(heights) or len(set(heights)) != len(heights):
        continue
    if heights != list(range(target)):
        print(f"header layout {hlen} bytes: heights are not 0..{target - 1}")
        continue
    by_height = {p[2]: p for p in parsed}
    pow_ok = all(p[5] == expected_daa_target(by_height, p[2]) for p in parsed if p[2] < transition)
    pos_ok = all(p[4] == 0 and p[5] == FF for p in parsed if p[2] >= transition)
    has12 = transition in by_height
    if pow_ok and pos_ok and has12:
        n_pow = sum(1 for p in parsed if p[2] < transition)
        n_pos = sum(1 for p in parsed if p[2] >= transition)
        print(f"header layout {hlen} bytes: {len(parsed)} blocks, "
              f"heights {min(heights)}..{max(heights)}, "
              f"{n_pow} PoW-form (< {transition}, target == DAA target), {n_pos} PoS-form (>= {transition}), "
              f"height {transition} present and PoS-form")
        print("Phase M1/M2 headers: PoW below 12, PoS at/above 12 — EXACT")
        sys.exit(0)
    print(f"header layout {hlen} bytes does not fit: "
          f"pow_ok={pow_ok} pos_ok={pos_ok} has12={has12} "
          f"({len(parsed)} records)")
print("FAIL: no header layout (228/196) fits the PoW-below-12 / PoS-at-12 split")
sys.exit(1)
PYEOF

# --- Phases M1c/M2/M3: replay node 1 (deterministic) -------------
# Node 1 holds 10/100 bonded stake, so alone it cannot finalize
# further (unlike node 0, which holds 70/100 after its rewards)
# — the replay cannot move the state. It serves the replayed
# tip for the bonded, mode, and balance checks.
note "Phase M1/M2/M3: replaying node 1 (10/100 stake, cannot finalize alone)"
"$BIN" run --datadir "$WORK/node1" --no-mine --run-secs 120 --rpc-addr 127.0.0.1:"$BASE_RPC_PORT" >> "$WORK/node1-replay.log" 2>&1 &
REPLAY_PID=$!
echo $REPLAY_PID >> "$ALL_PIDS"
sleep 4
pid_done "$REPLAY_PID" && fail "Phase M3: replay node exited during startup (see $WORK/node1-replay.log)"
# Replay sanity: same height and state root as the end of the run.
# NOTE (integration fix, 2026-11-30): do NOT read these from
# status.json — that is a FILE the node rewrites on its own
# schedule, and node1's copy still holds the LIVE run's values
# (height 121, root 7a33...), so the old check passed
# vacuously without the replay node ever serving anything.
# Query the live replay RPC instead. AND poll: the replay
# node's RPC serves the GENESIS view for the first seconds
# after startup (height 0, bonded 40) until the replayed tip
# is applied to the shared view — a single-shot read lands
# in that window (the original failure: node0 bonded 10).
# Wait until the view is current (height + root + bonded
# total all match) before any check below reads from it.
note "Phase M3: waiting for the replay node to serve the replayed tip"
REPLAY_HEIGHT=""; REPLAY_ROOT=""; TOTAL_R=""
deadline=$((SECONDS + 60))
while [ "$SECONDS" -lt "$deadline" ]; do
    REPLAY_HEIGHT="$(cli_status_field "$BASE_RPC_PORT" height)"
    REPLAY_ROOT="$(cli_status_field "$BASE_RPC_PORT" state_root)"
    TOTAL_R="$(cli_status_field "$BASE_RPC_PORT" bonded_stake_total)"
    if [ "$REPLAY_HEIGHT" = "$TARGET_HEIGHT" ] && [ "$REPLAY_ROOT" = "$ROOT_END" ] && [ "$TOTAL_R" = "100" ]; then
        break
    fi
    sleep 2
done
[ "$REPLAY_HEIGHT" = "$TARGET_HEIGHT" ] || fail "Phase M3: replay height is $REPLAY_HEIGHT, expected $TARGET_HEIGHT (see $WORK/node1-replay.log)"
[ "$REPLAY_ROOT" = "$ROOT_END" ] || fail "Phase M3: replay state root $REPLAY_ROOT != end-of-run root $ROOT_END"
[ "$TOTAL_R" = "100" ] || fail "Phase M3: replay bonded_stake_total is '$TOTAL_R', expected 100 — the replay node's view never caught up to the replayed tip (see $WORK/node1-replay.log)"
note "Phase M3: replay height $REPLAY_HEIGHT, root matches end of run, bonded 100"
# (c) Bonded totals on the replayed state: miner 10 + 12x5 = 70,
# each other validator 10, total 100.
note "Phase M1: checking bonded stakes on the replayed state"
for n in 0 1 2 3; do
    addr="$(node_addr "$n")"
    b="$(validator_bonded "$BASE_RPC_PORT" "$addr")"
    [ -n "$b" ] || fail "Phase M1: could not read bonded stake for node$n ($addr)"
    echo "  node$n bonded: $b"
    if [ "$n" = 0 ]; then
        [ "$b" = "70" ] || fail "Phase M1: miner (node 0) bonded is $b, expected 70 (10 genesis + 12 blocks x 5)"
    else
        [ "$b" = "10" ] || fail "Phase M1: node$n bonded is $b, expected 10 (genesis stake, never mined)"
    fi
done
TOTAL_BONDED="$(cli_status_field "$BASE_RPC_PORT" bonded_stake_total)"
[ "$TOTAL_BONDED" = "100" ] || fail "Phase M1: bonded_stake_total is '$TOTAL_BONDED', expected 100 (40 genesis + 12x5 rewards)"
note "Phase M1 PASS: miner earned exactly 5/block x 12 blocks (bonded 10 -> 70), total bonded 40 -> 100"
# M2, authoritative: mode / transition height / block reward.
note "Phase M2: checking mode + transition height + block reward on the replayed state"
check_mode_fields "$BASE_RPC_PORT" "Phase M2 (replay)"
note "Phase M2 PASS: mode pos, transition_height 12, block_reward 0; PoS blocks finalized to height $TARGET_HEIGHT"

# --- Phase M3: exact per-epoch split model -----------------------
EPOCH_R="$(cli_status_field "$BASE_RPC_PORT" epoch)"
POOL_R="$(cli_status_field "$BASE_RPC_PORT" epoch_reward_pool_scheduled)"
[ -n "$EPOCH_R" ] || fail "Phase M3: replay status has no epoch"
[ "$EPOCH_R" = "6" ] || fail "Phase M3: replay epoch is $EPOCH_R, expected 6 at height $TARGET_HEIGHT"
[ "$POOL_R" = "14384" ] || fail "Phase M3: replay scheduled pool is $POOL_R at epoch $EPOCH_R, expected 14384 (halving 730: no halving; the 60 block rewards come out of the SETTLED pool, not the scheduled figure)"
note "Phase M3: replay epoch $EPOCH_R, scheduled pool $POOL_R"
AGENT0="$(agent_addr 0)"
AGENT1="$(agent_addr 1)"
P0_JSON="$(rpc_points "$BASE_RPC_PORT" "$AGENT0")"
P1_JSON="$(rpc_points "$BASE_RPC_PORT" "$AGENT1")"
B0="$(rpc_balance "$BASE_RPC_PORT" "$AGENT0")"
B1="$(rpc_balance "$BASE_RPC_PORT" "$AGENT1")"
[ "$B0" -ge 0 ] 2>/dev/null || fail "Phase M3: could not read agent0 balance"
[ "$B1" -ge 0 ] 2>/dev/null || fail "Phase M3: could not read agent1 balance"
# Exact model check in Python; also writes the numbers the
# supply check needs (settled mints, block-reward total, burns).
P0_JSON="$P0_JSON" P1_JSON="$P1_JSON" B0="$B0" B1="$B1" \
AGENT0="$AGENT0" AGENT1="$AGENT1" AGENT_FUND="$AGENT_FUND" \
EPOCH_BLOCKS="$EPOCH_BLOCKS" HALVING_INTERVAL="$HALVING_INTERVAL" \
EPOCH_R="$EPOCH_R" TRANSITION="$EXPECTED_TRANSITION_HEIGHT" \
REWARD="$POW_BLOCK_REWARD" NUMBERS_FILE="$WORK/m3-numbers.txt" \
python3 <<'PYEOF' || fail "Phase M3: per-epoch split model mismatch (see above)"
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
epoch_blocks = int(os.environ["EPOCH_BLOCKS"])
transition = int(os.environ["TRANSITION"])
reward = int(os.environ["REWARD"])
# The replay epoch (6 at height 120). Epochs 0..EPOCH_R-1 are
# complete; epochs 0..EPOCH_R-3 have settled (e+3 <= EPOCH_R);
# burns were charged for epochs 4..EPOCH_R-1.
EXIT_EPOCH = int(os.environ["EPOCH_R"])
SETTLED_THROUGH = EXIT_EPOCH - 3
BURN_THROUGH = EXIT_EPOCH - 1

def pow_blocks(epoch):
    lo, hi = epoch * epoch_blocks, epoch * epoch_blocks + epoch_blocks - 1
    return max(0, min(hi + 1, transition) - lo)

def pool(epoch):
    # ADR-089 split: the daily pool minus the block rewards
    # issued in that epoch (halving 730: no halving here).
    base = 14384 >> (epoch // halving)
    return max(0, base - reward * pow_blocks(epoch))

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

print(f"epoch 0: pow_blocks={pow_blocks(0)}, pool={pool(0)} (expect 12 / 14324)")
assert pow_blocks(0) == 12 and pool(0) == 14324, "epoch-0 split is not 14,384 - 5x12"
for e in range(1, SETTLED_THROUGH + 1):
    assert pow_blocks(e) == 0 and pool(e) == 14384, f"epoch {e} should be all-PoS with full pool"

total_points = total0 + total1
print(f"agent0 points total={total0} by_epoch={p0}")
print(f"agent1 points total={total1} by_epoch={p1}")
assert total_points >= 1, "no points earned at all — the agents did not mine"
# The split term must really have been exercised: points earned
# in epoch 0 (whose pool is 14,324, not 14,384).
epoch0_points = p0.get(0, 0) + p1.get(0, 0)
print(f"points in epoch 0 (split pool 14,324): {epoch0_points}")
assert epoch0_points >= 1, "no points earned in epoch 0 — the 14,324 split pool was never exercised"
# Burns must actually have been charged: at least one point in
# epochs >= 4 (otherwise the burn term is zero and the test
# would pass without ever exercising the charge).
burn_points = sum(p0.get(e, 0) + p1.get(e, 0) for e in range(4, BURN_THROUGH + 1))
print(f"points in burn epochs 4-{BURN_THROUGH}: {burn_points}")
assert burn_points >= 1, f"no points earned in epochs 4-{BURN_THROUGH} — burn charge never exercised"

settled_mints = 0
for agent, pts, bal in ((a0, p0, b0), (a1, p1, b1)):
    expected = fund
    for e in range(0, SETTLED_THROUGH + 1):
        entries = [(a0, p0.get(e, 0)), (a1, p1.get(e, 0))]
        paid = distribute(pool(e), entries)
        expected += paid[agent]
        settled_mints += paid[agent]
    burn = 500 * sum(pts.get(e, 0) for e in range(4, BURN_THROUGH + 1))
    expected -= burn
    no_burn = expected + burn
    print(f"agent {agent[:12]}... balance={bal} expected={expected} "
          f"(settled +{expected - fund + burn}, burn -{burn})")
    assert bal == expected, (
        f"balance mismatch for {agent[:12]}...: actual {bal} != expected {expected} "
        f"(fund {fund}, burn {burn})")
    # The burn proof only applies to an agent that actually
    # earned burn-epoch points: an agent with burn == 0 has
    # no_burn == expected by construction, and `bal < no_burn`
    # would fail spuriously for it (observed: agent1 earned
    # no points in epochs 4-5, burn 0, balance exact — the
    # global `burn_points >= 1` guard above already proves
    # the burn term itself was exercised, by agent0).
    if burn > 0:
        assert bal < no_burn, "balance equals the no-burn model — burn was not charged"
print("Phase M3 model: EXACT match for both agents (ADR-089 split + settlement + burn)")

block_rewards_total = reward * sum(pow_blocks(e) for e in range(0, EXIT_EPOCH))
total_burn = 500 * burn_points
print(f"settled_mints={settled_mints} block_rewards_total={block_rewards_total} total_burn={total_burn}")
with open(os.environ["NUMBERS_FILE"], "w") as f:
    f.write(f"settled_mints={settled_mints}\n")
    f.write(f"block_rewards_total={block_rewards_total}\n")
    f.write(f"total_burn={total_burn}\n")
PYEOF
note "Phase M3 PASS: per-epoch split model matches exactly for both agents"

# --- Supply reconciliation (corrected expectation) ---------------
# supply-reconcile.sh's equation cannot close as-is: it has no
# term for settlement minting (pre-existing) or for block-reward
# issuance (Phase 13). With --burns set to the exact burn total,
# its excess must equal exactly settled_mints + block_rewards
# (both from the M3 model above). Anything else is a real gap.
note "Supply check: expecting reconcile excess == settled_mints + block_rewards_total exactly"
# shellcheck disable=SC1090
. "$WORK/m3-numbers.txt"
EXPECTED_EXCESS=$((settled_mints + block_rewards_total))
echo "  expected excess: settled_mints $settled_mints + block rewards $block_rewards_total = $EXPECTED_EXCESS (burns passed: $total_burn)"
SUPPLY_OUT="$("$ROOT/scripts/supply-reconcile.sh" --genesis "$GENESIS" --rpc "127.0.0.1:$BASE_RPC_PORT" --burns "$total_burn" 2>&1)"
SUPPLY_CODE=$?
echo "$SUPPLY_OUT" | sed 's/^/  supply: /'
case "$SUPPLY_OUT" in
    *"SUPPLY OK"*)
        fail "Supply check: reconcile printed SUPPLY OK, but the M3 model proves $EXPECTED_EXCESS of issuance (settled mints + block rewards) exists — the reconcile equation must be missing it, or the model is wrong; investigate, do not pass"
        ;;
esac
ACTUAL_EXCESS="$(printf '%s\n' "$SUPPLY_OUT" | sed -n 's/.*SUPPLY MISMATCH: excess \([0-9]*\).*/\1/p' | head -1)"
[ -n "$ACTUAL_EXCESS" ] || fail "Supply check: reconcile did not report an excess (exit $SUPPLY_CODE) — unexpected output, see above"
[ "$ACTUAL_EXCESS" = "$EXPECTED_EXCESS" ] || fail "Supply check: reconcile excess is $ACTUAL_EXCESS, expected exactly $EXPECTED_EXCESS (settled_mints $settled_mints + block rewards $block_rewards_total) — unexplained supply gap of $((ACTUAL_EXCESS - EXPECTED_EXCESS))"
note "Supply check PASS: reconcile excess $ACTUAL_EXCESS == settled mints $settled_mints + block rewards $block_rewards_total exactly (equation does NOT close as-is — see header comment)"
kill "$REPLAY_PID" 2>/dev/null || true
sleep 1

# --- Phase M4: restart persistence -------------------------------
# Restart node 3 alone (same datadir): it must resume in PoS
# mode with transition height 12 and the same state root, and
# must NOT advance (10/100 stake cannot finalize alone).
note "Phase M4: restarting node 3 alone (same datadir)"
# No --until-height: the node is already at the target and must
# stay up to serve status; it cannot advance alone (10/100
# stake), and --run-secs bounds the run.
"$BIN" run --datadir "$WORK/node3" --no-mine --run-secs 120 --rpc-addr 127.0.0.1:$((BASE_RPC_PORT + 3)) >> "$WORK/node3-restart.log" 2>&1 &
RESTART_PID=$!
echo $RESTART_PID > "$WORK/node3.pid"
echo $RESTART_PID >> "$ALL_PIDS"
# NOTE (integration fix, same as M3): height/root/bonded must be
# polled from the LIVE RPC, not status.json (stale file from the
# live run — the old loop exited on the first iteration without
# the restarted node serving anything) and not single-shot (the
# RPC serves the genesis view for the first seconds after
# startup until the replayed tip reaches the shared view).
M4_DEADLINE=$((SECONDS + 60))
M4_OK=0
RESTART_ROOT=""
while [ "$SECONDS" -lt "$M4_DEADLINE" ]; do
    h="$(cli_status_field "$((BASE_RPC_PORT + 3))" height)"
    r="$(cli_status_field "$((BASE_RPC_PORT + 3))" state_root)"
    t="$(cli_status_field "$((BASE_RPC_PORT + 3))" bonded_stake_total)"
    if [ "$h" = "$TARGET_HEIGHT" ] && [ "$r" = "$ROOT_END" ] && [ "$t" = "100" ]; then M4_OK=1; RESTART_ROOT="$r"; break; fi
    pid_done "$RESTART_PID" && fail "Phase M4: restarted node 3 exited before serving status (see $WORK/node3-restart.log)"
    sleep 2
done
[ "$M4_OK" = 1 ] || fail "Phase M4: restarted node 3 did not serve height $TARGET_HEIGHT + root $ROOT_END + bonded 100 within 60s (see $WORK/node3-restart.log)"
check_mode_fields "$((BASE_RPC_PORT + 3))" "Phase M4 (restarted node 3)"
# It must not advance on its own: same height 3 s later.
sleep 3
H_AFTER="$(cli_status_field "$((BASE_RPC_PORT + 3))" height)"
[ "$H_AFTER" = "$TARGET_HEIGHT" ] || fail "Phase M4: restarted node 3 advanced to height $H_AFTER alone (expected to stay at $TARGET_HEIGHT with 10/100 stake)"
note "Phase M4 PASS: restarted node 3 resumes in PoS mode, transition_height 12, same state root $RESTART_ROOT, height stable at $TARGET_HEIGHT"
kill "$RESTART_PID" 2>/dev/null || true
sleep 1

note "Phase 13 testnet PASS (M1 mining 5/block, M2 transition at height 12, M3 split 14,324 exact, M4 restart persists)"
PHASE13_OK=1
exit 0
