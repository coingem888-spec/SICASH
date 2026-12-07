#!/usr/bin/env bash
# SICASH supply reconciliation (Phase 11, item 12).
#
# Reconciles total supply from live chain state, over the CLI:
#
#   genesis_total + issued_total
#     = SUM(balances of every known address)
#     + SUM(bonded stake of every genesis validator)
#     + SUM(unbonding stake of every genesis validator)
#     + burns + bridge_locked + slashed
#
# Genesis supply is read from the genesis file (`fund` lines).
# Balances come from `sicash-node account` (plain text
# `balance: N`); bonded/unbonding from `sicash-node validator`
# (`bonded_stake:` / `unbonding_stake:`). Faucet drips need no
# term of their own: a drip is an ordinary Transfer from a
# genesis-funded account (ADR-046), so the recipient's balance
# already holds it. Wrapped bridge balances are a separate token
# and never enter this equation (ADR-040).
#
# What the CLI CANNOT see (no RPC/CLI exposes them), and what
# this script therefore takes as operator-supplied flags:
#   --burns N          total burned (mining + fee + bridge)
#   --bridge-locked N  native currently locked on the bridge
# Both default to 0. That default is EXACT for a fresh
# testnet (no burn transaction type exists yet, so burns are
# always 0 on a live node; no slash has ever landed). If burns
# or a bridge lock HAS happened and the operator does not pass
# the figure, the script does not silently balance — it fails
# loudly and names the remainder, which is exactly the
# unexplained amount.
#
# `--slashed` is NOT operator-supplied any more (Phase D, W6):
# the state carries the cumulative `slashed_total` ledger
# (ADR-060, Phase 12) and the script reads it from the node's
# `node_status` RPC instead. `--slashed N` remains as an
# explicit OVERRIDE — for reconciling a pre-field chain from
# slash receipts, or against a node binary too old to expose
# the field. When the flag is absent and the node does not
# expose `slashed_total`, the script dies loudly and tells the
# operator to pass `--slashed` explicitly; it never assumes 0.
#
# `issued_total` (Phase D, W6) is likewise read from state
# (`node_status`) and shown as an informational CLOSED-FORM
# CHECK: `genesis + issued_total == accounted`. The VERDICT
# itself still uses the pre-issuance equation (`accounted ==
# genesis`), because `scripts/phase13-testnet.sh` asserts the
# reconcile excess equals exactly `settled_mints +
# block_rewards_total` and fails if the script reports a clean
# close. Flipping the verdict to close as-is is a coordinator
# decision that must land together with a phase13-testnet.sh
# update — do not flip it here alone.
#
# Coverage limit, stated plainly: the RPC has no list-accounts
# method, so this script can only sum addresses it is told
# about — the genesis `fund` addresses, the genesis validators,
# and extra addresses in --addresses (one hex address per line,
# e.g. faucet recipients). An address nobody lists is invisible
# to it. Pass every address that ever received funds. The
# in-process test (supply_reconcile.rs) covers the full state;
# this script covers what an operator can observe from outside.
#
# Usage:
#   scripts/supply-reconcile.sh --genesis <genesis.txt>
#       [--rpc 127.0.0.1:9443] [--rpc-socket <path>]
#       [--addresses <file>] [--burns N] [--bridge-locked N]
#       [--slashed N] [--bin <path-to-sicash-node>]
#
# Exit 0 with `SUPPLY OK` when the equation closes, 1 with
# `SUPPLY MISMATCH` (naming missing/excess) when it does not.
# Any unreadable value is also a failure, never a silent zero.

set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/sicash-node"
GENESIS=""
RPC="127.0.0.1:9443"
RPC_SOCKET=""
ADDR_FILE=""
BURNS=0
BRIDGE_LOCKED=0
# --slashed is an explicit override only (Phase D, W6): when
# empty, the value is read from the node's state (see below).
SLASHED=""
SLASHED_EXPLICIT=0

die() { echo "ERROR: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --genesis) GENESIS="$2"; shift 2 ;;
        --rpc) RPC="$2"; shift 2 ;;
        --rpc-socket) RPC_SOCKET="$2"; shift 2 ;;
        --addresses) ADDR_FILE="$2"; shift 2 ;;
        --burns) BURNS="$2"; shift 2 ;;
        --bridge-locked) BRIDGE_LOCKED="$2"; shift 2 ;;
        --slashed) SLASHED="$2"; SLASHED_EXPLICIT=1; shift 2 ;;
        --bin) BIN="$2"; shift 2 ;;
        -h|--help)
            sed -n '2,71p' "$0"; exit 0 ;;
        *) die "unknown argument: $1 (see --help)" ;;
    esac
done

[ -n "$GENESIS" ] || die "--genesis <genesis.txt> is required"
[ -f "$GENESIS" ] || die "genesis file not found: $GENESIS"
if [ -n "$ADDR_FILE" ] && [ ! -f "$ADDR_FILE" ]; then
    die "addresses file not found: $ADDR_FILE"
fi
case "$BURNS $BRIDGE_LOCKED $SLASHED" in
    *[^0-9\ ]*) die "--burns/--bridge-locked/--slashed must be non-negative integers" ;;
esac
if [ -n "$RPC_SOCKET" ] && [ -n "$RPC" ] && [ "$RPC" != "127.0.0.1:9443" ]; then
    die "pass either --rpc or --rpc-socket, not both"
fi

# Build the binary if needed (same rule as local-testnet.sh).
if [ ! -x "$BIN" ]; then
    echo "== building sicash-node"
    (cd "$ROOT" && cargo build --bin sicash-node -q) \
        || die "cargo build failed"
fi
if ! command -v python3 >/dev/null 2>&1; then
    die "python3 is required (address derivation + big-int arithmetic)"
fi

if [ -n "$RPC_SOCKET" ]; then
    RPC_ARGS=(--rpc-socket "$RPC_SOCKET")
    RPC_DESC="unix:$RPC_SOCKET"
else
    RPC_ARGS=(--rpc "$RPC")
    RPC_DESC="$RPC"
fi

# --- node liveness + height (plain text: `height: N`) ------------
STATUS_OUT="$("$BIN" status "${RPC_ARGS[@]}" 2>&1)" \
    || die "cannot reach node at $RPC_DESC (is it running?)\n$STATUS_OUT"
HEIGHT="$(printf '%s\n' "$STATUS_OUT" | sed -n 's/^height: //p' | head -1)"
STATE_ROOT="$(printf '%s\n' "$STATUS_OUT" | sed -n 's/^state_root: //p' | head -1)"
[ -n "$HEIGHT" ] || die "status output had no 'height:' line:\n$STATUS_OUT"
echo "== node $RPC_DESC height $HEIGHT state_root ${STATE_ROOT:-?}"

# --- cumulative ledgers from state (Phase D, W6) ----------------
# `slashed_total` and `issued_total` live in the state
# (ADR-060, Phase D W6) and the node exposes both in its
# `node_status` RPC as decimal strings. The script reads them
# over the same RPC target it was given (TCP or Unix socket),
# with a plain python3 HTTP POST — the same `{"method",
# "params"}` shape the CLI uses (`crates/sicash-node/src/
# rpc.rs: rpc_request_body`). `--slashed` is an explicit
# override only; when it is absent and the node does not expose
# the field (a binary older than this change), the script dies
# loudly instead of assuming 0. `issued_total` is
# informational only (see the header comment): when the node
# does not expose it, the closed-form check is skipped, never
# assumed.
if [ -n "$RPC_SOCKET" ]; then
    RPC_TARGET="unix:$RPC_SOCKET"
else
    RPC_TARGET="tcp:$RPC"
fi
LEDGERS="$(python3 - "$RPC_TARGET" 2>&1 <<'PYEOF' || echo "__RPC_FAILED__"
import json, socket, sys, urllib.request

target = sys.argv[1]
body = json.dumps({"method": "node_status", "params": {}}).encode()
if target.startswith("tcp:"):
    addr = target[4:]
    req = urllib.request.Request(
        "http://" + addr + "/",
        data=body,
        headers={"Content-Type": "application/json"},
    )
    raw = urllib.request.urlopen(req, timeout=10).read()
elif target.startswith("unix:"):
    path = target[5:]
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(10)
    s.connect(path)
    head = (
        "POST / HTTP/1.1\r\nHost: localhost\r\n"
        "Content-Type: application/json\r\n"
        "Content-Length: %d\r\nConnection: close\r\n\r\n" % len(body)
    ).encode()
    s.sendall(head + body)
    chunks = []
    while True:
        b = s.recv(65536)
        if not b:
            break
        chunks.append(b)
    raw = b"".join(chunks)
    _, _, raw = raw.partition(b"\r\n\r\n")
else:
    raise SystemExit("bad RPC target: " + target)
d = json.loads(raw)
if not d.get("ok"):
    raise SystemExit("RPC error: " + str(d.get("error", "?")))
r = d["result"]
print("slashed_total=" + str(r.get("slashed_total", "")))
print("issued_total=" + str(r.get("issued_total", "")))
PYEOF
)"
case "$LEDGERS" in
    *"__RPC_FAILED__"*)
        die "cannot read node_status ledgers from $RPC_DESC (is the node running?)\n$LEDGERS" ;;
esac
STATE_SLASHED="$(printf '%s\n' "$LEDGERS" | sed -n 's/^slashed_total=//p' | head -1)"
STATE_ISSUED="$(printf '%s\n' "$LEDGERS" | sed -n 's/^issued_total=//p' | head -1)"
if [ "$SLASHED_EXPLICIT" = 1 ]; then
    SLASHED_SOURCE="operator-supplied (override)"
else
    case "$STATE_SLASHED" in
        ''|*[!0-9]*)
            die "node at $RPC_DESC does not expose slashed_total in node_status (binary older than Phase D?) — pass --slashed N explicitly (from slash receipts) or rebuild the node" ;;
        *)
            SLASHED="$STATE_SLASHED"
            SLASHED_SOURCE="from state (node_status.slashed_total)"
            ;;
    esac
fi
if [ -n "$STATE_ISSUED" ]; then
    case "$STATE_ISSUED" in
        ''|*[!0-9]*)
            echo "   (issued_total from state is unreadable: '$STATE_ISSUED' — closed-form check skipped)"
            ISSUED=""
            ;;
        *)
            ISSUED="$STATE_ISSUED"
            echo "   slashed_total $SLASHED ($SLASHED_SOURCE); issued_total $ISSUED (from state)"
            ;;
    esac
else
    ISSUED=""
    echo "   slashed_total $SLASHED ($SLASHED_SOURCE); issued_total unknown (node does not expose it — closed-form check skipped)"
fi

TMP="$(mktemp)"
trap 'rm -f "$TMP"' EXIT

# --- genesis: collect `fund` amounts + validator pubkeys --------
# (Fund amounts are summed exactly in python3 at the end, so no
# shell integer limit can hide a gap.)
VAL_PUBKEYS=""
FUND_COUNT=0
while read -r kw a b; do
    case "$kw" in
        fund) echo "fund $b" >> "$TMP"; FUND_COUNT=$((FUND_COUNT + 1)) ;;
        validator) VAL_PUBKEYS="$VAL_PUBKEYS $a" ;;
    esac
done < <(grep -v '^\s*#' "$GENESIS" | grep -v '^\s*$' || true)
echo "== genesis $GENESIS: $FUND_COUNT fund lines"

addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
print(hashlib.sha256(b"sicash-address-v1" + bytes.fromhex(sys.argv[1])).hexdigest())
PYEOF
}

# --- query one account balance (plain text `balance: N`) ----------
# Prints the balance on stdout, returns 0; on any unreadable
# value prints the reason to stderr and returns 1 (the caller
# must die — a `die` here would only exit the command
# substitution subshell).
account_balance() {
    local addr="$1" out bal
    out="$("$BIN" account "${RPC_ARGS[@]}" --address "$addr" 2>&1)" || {
        echo "account query failed for $addr:" >&2
        printf '%s\n' "$out" >&2
        return 1
    }
    bal="$(printf '%s\n' "$out" | sed -n 's/^balance: //p' | head -1)"
    case "$bal" in
        ''|'?')
            echo "account $addr returned no readable balance:" >&2
            printf '%s\n' "$out" >&2
            return 1
            ;;
        *[^0-9]*)
            echo "account $addr returned non-numeric balance '$bal'" >&2
            return 1
            ;;
    esac
    printf '%s' "$bal"
}

# --- query one validator's bonded + unbonding stake --------------
# Prints "bonded unbonding" on stdout, returns 0; returns 1 with
# the reason on stderr on any unreadable value (see above).
validator_stakes() {
    local addr="$1" out bonded unbonding
    out="$("$BIN" validator "${RPC_ARGS[@]}" --address "$addr" 2>&1)" || {
        echo "validator query failed for $addr (not a validator on this chain?):" >&2
        printf '%s\n' "$out" >&2
        return 1
    }
    bonded="$(printf '%s\n' "$out" | sed -n 's/^bonded_stake: //p' | head -1)"
    unbonding="$(printf '%s\n' "$out" | sed -n 's/^unbonding_stake: //p' | head -1)"
    case "$bonded" in
        ''|'?')
            echo "validator $addr returned no readable bonded_stake:" >&2
            printf '%s\n' "$out" >&2
            return 1
            ;;
        *[^0-9]*)
            echo "validator $addr returned non-numeric bonded_stake '$bonded'" >&2
            return 1
            ;;
    esac
    case "$unbonding" in
        ''|'?')
            echo "validator $addr returned no readable unbonding_stake:" >&2
            printf '%s\n' "$out" >&2
            return 1
            ;;
        *[^0-9]*)
            echo "validator $addr returned non-numeric unbonding_stake '$unbonding'" >&2
            return 1
            ;;
    esac
    printf '%s %s' "$bonded" "$unbonding"
}

# --- balances: genesis funds + extra addresses -------------------
SEEN=""
note_addr() { # $1 = address, $2 = label
    case " $SEEN " in
        *" $1 "*) echo "   (skip duplicate $1)"; return ;;
    esac
    SEEN="$SEEN $1"
    local bal
    bal="$(account_balance "$1")" || die "cannot reconcile: balance unreadable for $1"
    echo "   $2 $1 balance $bal"
    echo "balance $bal" >> "$TMP"
}
echo "== querying funded addresses"
while read -r kw a b; do
    [ "$kw" = "fund" ] || continue
    note_addr "$a" "fund"
done < <(grep -v '^\s*#' "$GENESIS" | grep -v '^\s*$' || true)
if [ -n "$ADDR_FILE" ]; then
    echo "== querying extra addresses from $ADDR_FILE"
    while read -r a; do
        [ -n "$a" ] || continue
        case "$a" in \#*) continue ;; esac
        note_addr "$a" "extra"
    done < "$ADDR_FILE"
fi

# --- stakes: genesis validators ----------------------------------
echo "== querying genesis validators"
for pub in $VAL_PUBKEYS; do
    vaddr="$(addr_of_pub "$pub")"
    stakes="$(validator_stakes "$vaddr")" || die "cannot reconcile: stakes unreadable for validator $vaddr"
    echo "   validator $vaddr bonded+unbonding: $stakes"
    echo "bonded ${stakes%% *}" >> "$TMP"
    echo "unbonding ${stakes##* }" >> "$TMP"
done

echo "burns $BURNS" >> "$TMP"
echo "bridge_locked $BRIDGE_LOCKED" >> "$TMP"
echo "slashed $SLASHED" >> "$TMP"

# --- exact verdict (python3: arbitrary-precision integers) -------
SLASHED_SOURCE="$SLASHED_SOURCE" ISSUED="$ISSUED" python3 - "$TMP" <<'PYEOF'
import os, sys

vals = {}
for line in open(sys.argv[1]):
    k, v = line.split()
    vals[k] = vals.get(k, 0) + int(v)

balances = vals.get("balance", 0)
bonded = vals.get("bonded", 0)
unbonding = vals.get("unbonding", 0)
burns = vals.get("burns", 0)
bridge_locked = vals.get("bridge_locked", 0)
slashed = vals.get("slashed", 0)
genesis = vals.get("fund", 0)
accounted = balances + bonded + unbonding + burns + bridge_locked + slashed

print("== supply reconciliation")
print(f"   genesis_total : {genesis}")
print(f"   balances      : {balances}")
print(f"   bonded        : {bonded}")
print(f"   unbonding     : {unbonding}")
print(f"   burns         : {burns} (operator-supplied; not visible via RPC)")
print(f"   bridge_locked : {bridge_locked} (operator-supplied; not visible via RPC)")
print(f"   slashed       : {slashed} ({os.environ.get('SLASHED_SOURCE', 'from state')})")
print(f"   accounted     : {accounted}")
# Closed-form check (Phase D, W6; INFORMATIONAL ONLY — it never
# changes the verdict or the exit code; see the header comment).
# With the cumulative issuance ledger, the equation closes as-is:
# genesis + issued_total == accounted. The verdict below still
# uses the pre-issuance equation for compatibility with
# phase13-testnet.sh's excess assertion.
issued = os.environ.get("ISSUED", "")
if issued != "":
    issued = int(issued)
    closed_total = genesis + issued
    print(f"   closed-form   : genesis + issued_total = {closed_total} "
          f"vs accounted {accounted} -> "
          f"{'CLOSES' if closed_total == accounted else 'DOES NOT CLOSE'} "
          f"(issued_total {issued} from state; informational)")
if accounted == genesis:
    print("SUPPLY OK: accounted == genesis_total, no unexplained remainder")
    sys.exit(0)
if accounted < genesis:
    print(f"SUPPLY MISMATCH: missing {genesis - accounted} "
          f"(genesis_total {genesis} - accounted {accounted}); "
          f"unaccounted supply — check for unlisted addresses, "
          f"unreported burns/locks/slashes")
    sys.exit(1)
print(f"SUPPLY MISMATCH: excess {accounted - genesis} "
      f"(accounted {accounted} - genesis_total {genesis}); "
      f"more supply accounted for than genesis issued — "
      f"check for a double-counted address or a wrong genesis file")
sys.exit(1)
PYEOF
