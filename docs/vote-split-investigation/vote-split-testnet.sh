#!/usr/bin/env bash
# SICASH vote-split reproduction testnet (ADR-106).
#
# Two real nodes, bonded 2,425 / 2,335 (total 4,760, quorum 3,174 —
# the exact live Part D split: neither node alone can finalize),
# BOTH mining, protocol params S=100,000 / H=43,200 (decided
# values), epoch 1,440 blocks, halving 730. Separate local
# datadirs under /tmp, local ports only — never the live datadir
# (~/workspace/sicash-vm-join), never the Part C datadir, never
# the live ports.
#
# What it measures: whether the chain keeps finalizing, and — the
# vote-split signature — how long heights stall with
# "own proposal rejected: a different proposal ... was already
# accepted for this round" lines in the node logs (competing
# proposals for the same round, no finalization).
#
# Honest scope note (read before claiming a reproduction): the
# binary under test is HEAD, which INCLUDES the ADR-095 30 s
# miner re-job. On HEAD a split cannot wedge FOREVER the way the
# live chain did, because the live binary (4d4ce2d) predates
# ADR-095: after 30 s idle each node retires its solved job and
# grinds a fresh block hash, which re-opens a first-sight race.
# So the unmodified-HEAD run is expected to show REPEATED
# TRANSIENT splits (heights stalled 30 s–several min with
# competing-proposal rejections, then recovery) — the wedge
# mechanism reproduced, but self-healing via fresh hashes. The
# live permanent stall additionally needed the pre-ADR-095
# binary (no fresh hashes ever) + the gossip dedup sealing the
# round-jump escape. The fix is TWO parts (ADR-106): (a) the
# round in the proposal gossip identity, and (f) a randomized
# 0–1 s proposal delay in PoW mode. Part (a) alone was MEASURED
# insufficient on this script: the (a)-only binary stuck at one
# height for 6+ min (~200 rounds) with re-proposals reaching
# the peer engine every round but always rejected as
# DuplicateProposal — both nodes' 100 ms ticks stay
# phase-aligned, so the pre-act window never opens. Part (f)
# breaks that alignment (independent per-round delays: the
# earlier node wins the round), and the (a)+(f) binary is
# expected to finalize steadily, a few rounds per height at
# most. If (a)+(f) does NOT beat the unmodified run clearly,
# that is a failed verification — say so, do not claim it.
#
# Usage:
#   docs/vote-split-investigation/vote-split-testnet.sh <label> <run-secs> [target-height]
#     label:        run tag; work dir is /tmp/sicash-vote-split-<label>
#     run-secs:     how long to run (e.g. 2400 = 40 min)
#     target-height: stop early when both nodes reach it (default: no early stop)
#   Example (old code):  git stash && ./.../vote-split-testnet.sh old 2400
#   Example (fixed):     git stash pop && ./.../vote-split-testnet.sh fixed 2400
#
# Exit 0 when the run completed and the summary was written
# (PASS/FAIL of the liveness question is IN the summary, not the
# exit code — read $WORK/SUMMARY.md). Exit 1 on setup failure.
#
# Output: per-node logs, status samples every 10 s, and SUMMARY.md
# with: heights reached, longest stall (s), stall count (>60 s
# without a finalized height), "own proposal rejected" count per
# node, and the wall-clock timeline of finalized heights.

set -u

LABEL="${1:-run}"
RUN_SECS="${2:-2400}"
TARGET_HEIGHT="${3:-0}"

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="${VOTE_SPLIT_BIN:-$ROOT/target/release/sicash-node}"
WORK="${VOTE_SPLIT_WORKDIR:-/tmp/sicash-vote-split-$LABEL}"
BASE_PORT="${VOTE_SPLIT_BASE_PORT:-19533}"
BASE_RPC_PORT="${VOTE_SPLIT_BASE_RPC_PORT:-19544}"
# Test chain id (next free test id; test-only, never a live value).
CHAIN_ID_DEC="$(python3 -c 'print(0x5349434153480020)')"
FUND=1000000
STAKE0=2425
STAKE1=2335
EPOCH_BLOCKS=1440
HALVING_INTERVAL=730
TRANSITION_S=100000
TRANSITION_H=43200

fail() { echo "FAIL: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -x "$BIN" ] || fail "release binary missing: $BIN (build it first: cargo build --release --bin sicash-node)"
rm -rf "$WORK"
mkdir -p "$WORK"

addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}

note "initializing 2 nodes in $WORK (label $LABEL, run ${RUN_SECS}s)"
for i in 0 1; do
    d="$WORK/node$i"
    "$BIN" init --datadir "$d" --chain-id "$CHAIN_ID_DEC" > "$WORK/init$i.log" 2>&1 \
        || fail "init node$i failed (see $WORK/init$i.log)"
    port=$((BASE_PORT + i))
    sed -i "s/listen_addr = \"127.0.0.1:9333\"/listen_addr = \"127.0.0.1:$port\"/" "$d/config.toml" \
        || fail "could not set port for node$i"
done

GENESIS="$WORK/genesis.txt"
{
    echo "# SICASH vote-split reproduction genesis (valueless test funds only)."
    echo "# 2 validators bonded 2425/2335 (total 4760, quorum 3174 — the live Part D split)."
    echo "# S=100000 H=43200 (decided values); epoch 1440, halving 730."
    echo "chain_id = $CHAIN_ID_DEC"
    echo "param epoch-length-blocks $EPOCH_BLOCKS"
    echo "param halving-interval-epochs $HALVING_INTERVAL"
    echo "param transition-stake-threshold $TRANSITION_S"
    echo "param transition-height $TRANSITION_H"
    for i in 0 1; do
        pub="$(tr -d '\n' < "$WORK/node$i/node_key.pub")"
        addr="$(addr_of_pub "$pub")"
        stake=$STAKE0; [ "$i" = 1 ] && stake=$STAKE1
        echo "fund $addr $FUND"
        echo "validator $pub $stake"
    done
} > "$GENESIS"
for i in 0 1; do cp "$GENESIS" "$WORK/node$i/genesis.txt"; done
note "genesis written — stakes $STAKE0/$STAKE1 (total 4760, quorum 3174), S=$TRANSITION_S H=$TRANSITION_H"

status_height() {
    python3 -c "import json,sys; print(json.load(open('$WORK/node$1/status.json'))['height'])" 2>/dev/null || echo -1
}

# --- start: both nodes mine (default); node1 bootstraps to node0 ---
note "starting both nodes (both mining)"
"$BIN" run --datadir "$WORK/node0" --run-secs "$RUN_SECS" --rpc-addr "127.0.0.1:$BASE_RPC_PORT" \
    >> "$WORK/node0.log" 2>&1 &
PID0=$!
"$BIN" run --datadir "$WORK/node1" --bootstrap "127.0.0.1:$BASE_PORT" --run-secs "$RUN_SECS" \
    --rpc-addr "127.0.0.1:$((BASE_RPC_PORT + 1))" \
    >> "$WORK/node1.log" 2>&1 &
PID1=$!
echo "$PID0" > "$WORK/node0.pid"; echo "$PID1" > "$WORK/node1.pid"

cleanup() {
    kill "$PID0" "$PID1" 2>/dev/null || true
    sleep 1
    kill -9 "$PID0" "$PID1" 2>/dev/null || true
}
trap cleanup EXIT

# --- sample heights every 10 s until both nodes exit or target hit ---
SAMPLES="$WORK/heights.csv"
echo "elapsed_s,height0,height1" > "$SAMPLES"
START=$SECONDS
while [ $((SECONDS - START)) -lt "$RUN_SECS" ]; do
    sleep 10
    h0="$(status_height 0)"; h1="$(status_height 1)"
    echo "$((SECONDS - START)),$h0,$h1" >> "$SAMPLES"
    if [ "$TARGET_HEIGHT" != "0" ] && [ "$h0" -ge "$TARGET_HEIGHT" ] 2>/dev/null \
        && [ "$h1" -ge "$TARGET_HEIGHT" ] 2>/dev/null; then
        note "target height $TARGET_HEIGHT reached by both nodes after $((SECONDS - START))s"
        break
    fi
    kill -0 "$PID0" 2>/dev/null || kill -0 "$PID1" 2>/dev/null || break
done
wait "$PID0" 2>/dev/null; wait "$PID1" 2>/dev/null
cleanup
trap - EXIT

# --- summary ---
python3 - "$WORK" "$LABEL" "$RUN_SECS" <<'PYEOF' || echo "summary python failed" >&2
import sys, os, re
work, label, run_secs = sys.argv[1], sys.argv[2], int(sys.argv[3])

def height_series():
    rows = []
    with open(os.path.join(work, "heights.csv")) as f:
        next(f)
        for line in f:
            parts = line.strip().split(",")
            if len(parts) == 3:
                try:
                    rows.append((int(parts[0]), int(parts[1]), int(parts[2])))
                except ValueError:
                    pass
    return rows

rows = height_series()
final_h = max([max(h0, h1) for _, h0, h1 in rows], default=-1)
# Stall analysis on the best (max) height series: gaps > 60 s
# with no height increase.
stalls = []  # (start_elapsed, duration_s, height)
if rows:
    cur_h = max(rows[0][1], rows[0][2])
    cur_start = rows[0][0]
    prev_t = rows[0][0]
    for t, h0, h1 in rows[1:]:
        h = max(h0, h1)
        if h > cur_h:
            if t - cur_start > 60:
                stalls.append((cur_start, t - cur_start, cur_h))
            cur_h, cur_start = h, t
        prev_t = t
    if prev_t - cur_start > 60:
        stalls.append((cur_start, prev_t - cur_start, cur_h))
longest = max((d for _, d, _ in stalls), default=0)

def count_rejections(node):
    n = 0
    p = os.path.join(work, f"node{node}.log")
    if os.path.exists(p):
        with open(p, errors="replace") as f:
            for line in f:
                if "own proposal rejected: a different proposal" in line:
                    n += 1
    return n

def count_lines(node, pat):
    n = 0
    p = os.path.join(work, f"node{node}.log")
    if os.path.exists(p):
        with open(p, errors="replace") as f:
            for line in f:
                if pat in line:
                    n += 1
    return n

r0, r1 = count_rejections(0), count_rejections(1)
fin0 = count_lines(0, "finalized height=")
fin1 = count_lines(1, "finalized height=")

summary = []
summary.append(f"# Vote-split testnet run: {label}")
summary.append("")
summary.append(f"- work dir: {work}")
summary.append(f"- run budget: {run_secs}s; samples: {len(rows)}")
summary.append(f"- final height (max over nodes): {final_h}")
summary.append(f"- finalized lines in logs: node0={fin0} node1={fin1}")
summary.append(f"- stalls > 60 s without a finalized height: {len(stalls)}; longest: {longest}s")
for s, d, h in stalls:
    summary.append(f"  - stall at height {h}: {d}s starting at elapsed {s}s")
summary.append(f"- 'own proposal rejected: a different proposal' lines: node0={r0} node1={r1} (total {r0 + r1})")
summary.append("")
if len(stalls) == 0 and final_h > 0:
    summary.append("VERDICT: no stall > 60 s observed in this run — chain kept finalizing.")
else:
    summary.append("VERDICT: stalls observed (see list above) — compare against the other run's summary.")
with open(os.path.join(work, "SUMMARY.md"), "w") as f:
    f.write("\n".join(summary) + "\n")
print("\n".join(summary))
PYEOF
note "done — work dir kept at $WORK (SUMMARY.md, heights.csv, node*.log)"
