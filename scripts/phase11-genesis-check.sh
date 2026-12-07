#!/usr/bin/env bash
# Phase 11 (Worker A, item 1) — genesis reproducibility check.
#
# Verifies the public-testnet genesis procedure is reproducible
# and documented:
#   1. Re-runs scripts/make-public-genesis.sh twice from the
#      recorded launch inputs (validator pubkey + stake, faucet
#      address) and compares the outputs.
#   2. Compares the non-comment lines of a fresh generation
#      against the recorded launch genesis
#      docs/testnet/genesis-launch-2026-11-28.txt.
#   3. Checks the validator fund address is the ADR-006
#      derivation of the recorded validator pubkey.
#
# HONEST LIMIT (recorded, not hidden): byte-exact reproduction
# of the launch file is IMPOSSIBLE by design — the generator
# stamps a UTC timestamp into the header comment line 1, so two
# runs from identical inputs differ in that one line (and in
# nothing else). What reproduces exactly is every
# machine-meaningful line (chain_id, fund, validator). The
# faucet address is taken as recorded input: it is an address,
# not a pubkey, and nothing in the repo can prove it belongs
# to the launch operator's key (the private key is correctly
# NOT in the repo). The launch genesis is a TESTNET genesis
# (temporary validator set, faucet TEST) — never a mainnet
# genesis.
#
# Usage: scripts/phase11-genesis-check.sh
#   [LAUNCH=<path>] [VALIDATOR_PUB=<hex>] [VALIDATOR_STAKE=<n>]
#   [VALIDATOR_FUND_ADDR=<hex>] [FAUCET_ADDR=<hex>]
# Defaults are the 28/11 launch (the Phase 11 verification).
# For a fresh launch, pass the new launch record + its inputs
# as environment variables — the checks are the same.
# Exit 0 on PASS, 1 on FAIL. No network, no spend, writes only
# under /tmp (plus nothing in the repo).

set -u

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LAUNCH="${LAUNCH:-$ROOT/docs/testnet/genesis-launch-2026-11-28.txt}"
# Recorded launch inputs (from the launch genesis file itself).
VALIDATOR_PUB="${VALIDATOR_PUB:-5fed1c9baa00883d88575b4ebe340d2cfe0ddb6c182a6c408b2598baa8e9a17d}"
VALIDATOR_STAKE="${VALIDATOR_STAKE:-100}"
VALIDATOR_FUND_ADDR="${VALIDATOR_FUND_ADDR:-bc0aab7c5f7309bd886c2af7db1107f40183be146811bc43a99fb6a5d34acef0}"
FAUCET_ADDR="${FAUCET_ADDR:-7d496ed84c0c17b56d7e36c81768d1ef1392d824f3fd1e746e34d422402283ee}"

fail() { echo "FAIL: $*" >&2; exit 1; }
note() { echo "== $*"; }

[ -f "$LAUNCH" ] || fail "launch genesis not found: $LAUNCH"

WORK="$(mktemp -d /tmp/sicash-p11-genesis-XXXXXX)"
trap 'rm -rf "$WORK"' EXIT

# --- 1. address derivation (ADR-006) ------------------------------
note "check 1: validator fund address = SHA-256(b\"sicash-address-v1\" || pubkey)"
DERIVED="$(python3 - "$VALIDATOR_PUB" <<'PYEOF'
import hashlib, sys
print(hashlib.sha256(b"sicash-address-v1" + bytes.fromhex(sys.argv[1])).hexdigest())
PYEOF
)"
[ "$DERIVED" = "$VALIDATOR_FUND_ADDR" ] \
    || fail "address derivation mismatch: derived $DERIVED, launch file has $VALIDATOR_FUND_ADDR"
echo "address derivation OK: $DERIVED"

# --- 2. generate twice from the recorded launch inputs ------------
note "check 2: generate twice from the recorded launch inputs"
"$ROOT/scripts/make-public-genesis.sh" \
    --validator "$VALIDATOR_PUB:$VALIDATOR_STAKE" \
    --faucet "$FAUCET_ADDR" \
    --out "$WORK/gen-a.txt" > "$WORK/gen-a.log" 2>&1 \
    || { cat "$WORK/gen-a.log" >&2; fail "first generation failed"; }
sleep 2  # force a different timestamp line, so the test is real
"$ROOT/scripts/make-public-genesis.sh" \
    --validator "$VALIDATOR_PUB:$VALIDATOR_STAKE" \
    --faucet "$FAUCET_ADDR" \
    --out "$WORK/gen-b.txt" > "$WORK/gen-b.log" 2>&1 \
    || { cat "$WORK/gen-b.log" >&2; fail "second generation failed"; }

# --- 3. the two runs differ ONLY in the timestamp comment ---------
note "check 3: the two runs differ only in the timestamp header line"
sed 's/^# SICASH public testnet genesis (Phase 9, generated .*).$/# TIMESTAMP/' \
    "$WORK/gen-a.txt" > "$WORK/gen-a-nots.txt"
sed 's/^# SICASH public testnet genesis (Phase 9, generated .*).$/# TIMESTAMP/' \
    "$WORK/gen-b.txt" > "$WORK/gen-b-nots.txt"
diff "$WORK/gen-a-nots.txt" "$WORK/gen-b-nots.txt" \
    || fail "runs differ in more than the timestamp line"
echo "two runs identical except timestamp line (expected: generator stamps UTC time)"

# --- 4. non-comment lines match the launch genesis exactly --------
note "check 4: fresh generation matches the launch genesis (non-comment lines)"
grep -v '^#' "$WORK/gen-a.txt" > "$WORK/gen-a-nc.txt"
grep -v '^#' "$LAUNCH" > "$WORK/launch-nc.txt"
diff "$WORK/gen-a-nc.txt" "$WORK/launch-nc.txt" \
    || fail "fresh generation differs from the launch genesis (non-comment lines)"
echo "non-comment lines identical to $LAUNCH"

# --- 5. the generator already validated via init (its own step) ---
grep -q "genesis written to" "$WORK/gen-a.log" \
    || fail "generator log shows no successful validation"
echo "generator's own init-validation passed (see make-public-genesis.sh)"

echo "PHASE 11 GENESIS CHECK PASS"
echo "reproduces exactly: chain_id, fund lines, validator line (structure + values)"
echo "does NOT reproduce byte-exactly: header timestamp comment (by design)"
echo "not verifiable from the repo: faucet address ownership (private key not in repo, correctly)"
echo "launch genesis is a TESTNET genesis (temporary validator set, faucet TEST) — not mainnet"
exit 0
