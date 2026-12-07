#!/usr/bin/env bash
# Generate the public-testnet genesis file (Phase 9, ADR-047).
#
# The launch operator runs this once, with the real bootstrap
# validators' public keys and the faucet address:
#
#   scripts/make-public-genesis.sh \
#     --validator <pubkey-hex>:<stake> [--validator ...] \
#     --faucet <faucet-address-hex> [--faucet-fund <amount>] \
#     [--validator-fund <amount>] [--out <path>]
#
# Defaults: validator-fund 1,000,000, faucet-fund 1,000,000.
# The output is validated: a temporary `sicash-node init`
# with the public-testnet chain id must accept the file (it
# checks the chain id matches and the genesis builds a state).
# The script prints the file path and the funded addresses.
#
# The validator set this produces is TEMPORARY (labelled in
# the output file): it starts the testnet, it is not a founder
# set, and it confers no permanent privilege. The faucet
# account is an ordinary funded account, not a mint.
#
# Exit 0 on success, 1 on any error. No network, no spend.

set -u

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/debug/sicash-node"
# Prebuilt-binary override (vietlot-micro deploy): when SICASH_NODE_BIN
# points at an existing executable, use it and skip the cargo build —
# the target has no cargo and no source tree.
if [ -n "${SICASH_NODE_BIN:-}" ]; then
    BIN="$SICASH_NODE_BIN"
fi
CHAIN_ID_DEC="6001401926297059337"
VALIDATOR_FUND=1000000
FAUCET_FUND=1000000
OUT="$ROOT/docs/testnet/genesis-public-testnet.txt"
# The template file is the documentation; the generated file
# goes next to it unless --out says otherwise. Refuse to
# overwrite the template's own path without --force: the
# template must stay a template.
FORCE=0
VALIDATORS=()
FAUCET=""

fail() { echo "FAIL: $*" >&2; exit 1; }
note() { echo "== $*"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --validator) VALIDATORS+=("$2"); shift 2 ;;
        --faucet) FAUCET="$2"; shift 2 ;;
        --faucet-fund) FAUCET_FUND="$2"; shift 2 ;;
        --validator-fund) VALIDATOR_FUND="$2"; shift 2 ;;
        --out) OUT="$2"; shift 2 ;;
        --force) FORCE=1; shift ;;
        *) fail "unknown argument '$1'" ;;
    esac
done

[ "${#VALIDATORS[@]}" -ge 1 ] || fail "at least one --validator <pubkey-hex>:<stake> is required"
[ -n "$FAUCET" ] || fail "--faucet <faucet-address-hex> is required"
case "$OUT" in
    *genesis-public-testnet.txt) [ "$FORCE" = 1 ] || fail "refusing to overwrite the template docs/testnet/genesis-public-testnet.txt without --force (use --out <other-path>)" ;;
esac

# Address = SHA-256(b"sicash-address-v1" || pubkey) (ADR-006).
addr_of_pub() {
    python3 - "$1" <<'PYEOF'
import hashlib, sys
pk = bytes.fromhex(sys.argv[1])
print(hashlib.sha256(b"sicash-address-v1" + pk).hexdigest())
PYEOF
}
is_hex32() {
    python3 - "$1" <<'PYEOF' 2>/dev/null
import sys
b = bytes.fromhex(sys.argv[1])
sys.exit(0 if len(b) == 32 else 1)
PYEOF
}

if [ -n "${SICASH_NODE_BIN:-}" ]; then
    note "using prebuilt binary $BIN (skipping cargo build)"
    [ -x "$BIN" ] || fail "SICASH_NODE_BIN '$BIN' is not executable"
else
    note "building sicash-node (validation needs the binary)"
    (cd "$ROOT" && cargo build --bin sicash-node -q) || fail "cargo build failed"
fi

TMP="$(mktemp -d /tmp/sicash-genesis-XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

{
    echo "# SICASH public testnet genesis (Phase 9, generated $(date -u +%Y-%m-%dT%H:%M:%SZ))."
    echo "# TEMPORARY initial validator set: it starts the testnet only."
    echo "# It is NOT a founder set and confers no permanent privilege;"
    echo "# any validator may join later by bonding (see docs/testnet/JOIN.md)."
    echo "# Testnet tokens are WORTHLESS by design. No real value, no mainnet."
    echo "chain_id = $CHAIN_ID_DEC"
    for v in "${VALIDATORS[@]}"; do
        pub="${v%%:*}"
        stake="${v##*:}"
        is_hex32 "$pub" || fail "validator pubkey '$pub' is not 32 bytes of hex"
        case "$stake" in ''|*[!0-9]*) fail "validator stake '$stake' is not a non-negative integer" ;; esac
        addr="$(addr_of_pub "$pub")"
        echo "fund $addr $VALIDATOR_FUND"
        echo "validator $pub $stake"
    done
    is_hex32 "$FAUCET" || fail "faucet address '$FAUCET' is not 32 bytes of hex"
    echo "fund $FAUCET $FAUCET_FUND"
} > "$TMP/genesis.txt"

note "validating the genesis with a temporary init"
"$BIN" init --datadir "$TMP/node" --chain-id "$CHAIN_ID_DEC" --genesis "$TMP/genesis.txt" > "$TMP/init.log" 2>&1 \
    || { cat "$TMP/init.log" >&2; fail "genesis rejected by init (see above)"; }

mkdir -p "$(dirname "$OUT")"
cp "$TMP/genesis.txt" "$OUT"
note "genesis written to $OUT"
echo "validators: ${#VALIDATORS[@]} (funded $VALIDATOR_FUND each)"
echo "faucet: $FAUCET (funded $FAUCET_FUND)"
echo "chain_id: $CHAIN_ID_DEC"
