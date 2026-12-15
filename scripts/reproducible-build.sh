#!/usr/bin/env bash
# SICASH reproducible build (ADR-126; supersedes the Phase 11 item 8
# same-checkout version).
#
# Builds the `sicash-node` RELEASE binary twice, each time from a
# DIFFERENT checkout path (two fresh `git archive` copies of HEAD),
# with canonical path remapping, and checks the two binaries are
# byte-identical (same sha256). Byte-identical across checkout paths
# on one machine, with the toolchain pinned by rust-toolchain.toml,
# is the cross-machine claim: another machine with rustc 1.100.0
# (rustup selects it from rust-toolchain.toml) running this script
# gets the same hash.
#
# Usage:
#   scripts/reproducible-build.sh [--out-dir DIR]
#
#   --out-dir DIR   where to put the two binaries + manifest.txt
#                   (default: /tmp/sicash-repro).
#
# What makes the build reproducible:
#   - Same source: both checkouts are `git archive HEAD`; the script
#     refuses a dirty tracked tree (commit first).
#   - Same toolchain: rust-toolchain.toml pins rustc 1.100.0;
#     `cargo --locked` pins dependency versions via Cargo.lock.
#   - Same paths after remapping: rustc embeds source paths in panic
#     locations, so every machine-specific prefix (checkout dir,
#     CARGO_HOME, RUSTUP_HOME, target dir) is remapped to a canonical
#     placeholder with --remap-path-prefix.
#   - No timestamps: rustc does not embed build timestamps;
#     SOURCE_DATE_EPOCH is set from the commit time anyway.
#   - CARGO_INCREMENTAL=0; release profile, debug = false workspace-
#     wide, so no debuginfo embeds paths.
#
# A plain `cargo build --release` without these remaps still yields
# a correct, working binary — its SHA simply depends on the local
# toolchain patch version and checkout path. Verify such builds by
# source identity (commit + blob hashes), not by binary SHA.
#
# Exit 0 when the two hashes match, 1 otherwise (or on build error).

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="/tmp/sicash-repro"

while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir) OUT_DIR="$2"; shift 2 ;;
        --help|-h)
            sed -n '2,40p' "$0"
            exit 0
            ;;
        *) echo "reproducible-build.sh: unknown argument '$1'" >&2; exit 2 ;;
    esac
done

# cargo lives in ~/.cargo/bin on the dev VM; a plain shell may not
# have it on PATH. Add it if needed (no-op elsewhere).
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# A caller-set RUSTFLAGS would silently change the artifact; this
# script sets its own canonical remaps instead.
if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
    echo "reproducible-build.sh: RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS is set in the environment;" >&2
    echo "  unset it — this script supplies the canonical --remap-path-prefix flags itself." >&2
    exit 2
fi

if [ -n "$(cd "$ROOT" && git status --porcelain --untracked-files=no)" ]; then
    echo "reproducible-build.sh: working tree has tracked modifications; commit first." >&2
    echo "  (Both checkouts are git archive HEAD, so uncommitted changes would be silently excluded.)" >&2
    exit 2
fi

COMMIT="$(cd "$ROOT" && git rev-parse HEAD)"
COMMIT_TIME="$(cd "$ROOT" && git log -1 --format=%ct)"
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$COMMIT_TIME}"
LOCK_HASH="$(sha256sum "$ROOT/Cargo.lock" | cut -d' ' -f1)"
RUSTC_VERSION="$(rustc --version)"
CARGO_VERSION="$(cargo --version)"

mkdir -p "$OUT_DIR"
export CARGO_TERM_COLOR=never
export CARGO_INCREMENTAL=0

build_once() {
    local n="$1"
    local checkout="$OUT_DIR/checkout-$n"
    local target="$OUT_DIR/target-$n"
    echo "=== build $n: checkout $checkout ===" >&2
    rm -rf "$checkout" "$target"
    mkdir -p "$checkout"
    (cd "$ROOT" && git archive HEAD) | tar -x -C "$checkout"
    # Canonical remaps: every machine-specific absolute prefix maps
    # to the same placeholder in both builds (and on other machines).
    local remaps="--remap-path-prefix=$checkout=/sicash-src"
    remaps="$remaps --remap-path-prefix=$target=/sicash-target"
    remaps="$remaps --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/sicash-cargo"
    remaps="$remaps --remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/sicash-rustup"
    (cd "$checkout" && RUSTFLAGS="$remaps" CARGO_TARGET_DIR="$target" \
        cargo build --release --locked -p sicash-node --bin sicash-node) >&2
    cp "$target/release/sicash-node" "$OUT_DIR/sicash-node.build$n"
    sha256sum "$OUT_DIR/sicash-node.build$n" | cut -d' ' -f1
}

HASH1="$(build_once 1)"
HASH2="$(build_once 2)"

SIZE1="$(stat -c%s "$OUT_DIR/sicash-node.build1")"
SIZE2="$(stat -c%s "$OUT_DIR/sicash-node.build2")"

if [ "$HASH1" = "$HASH2" ]; then
    RESULT="REPRODUCIBLE (byte-identical across checkout paths)"
else
    RESULT="NOT REPRODUCIBLE (hashes differ)"
fi

cat > "$OUT_DIR/manifest.txt" <<EOF
SICASH reproducible build manifest (ADR-126)
=============================================
result: $RESULT
date (UTC): $(date -u +%Y-%m-%dT%H:%M:%SZ)
repo: $ROOT
commit: $COMMIT
Cargo.lock sha256: $LOCK_HASH
rustc: $RUSTC_VERSION
cargo: $CARGO_VERSION
SOURCE_DATE_EPOCH: $SOURCE_DATE_EPOCH
profile: release (debug = false, per workspace Cargo.toml)
commands (run twice, from two different git-archive checkouts):
  RUSTFLAGS="--remap-path-prefix=<checkout>=/sicash-src --remap-path-prefix=<target>=/sicash-target --remap-path-prefix=<CARGO_HOME>=/sicash-cargo --remap-path-prefix=<RUSTUP_HOME>=/sicash-rustup" CARGO_TARGET_DIR=<target> CARGO_INCREMENTAL=0 cargo build --release --locked -p sicash-node --bin sicash-node
binary 1: sicash-node.build1  size=$SIZE1  sha256=$HASH1
binary 2: sicash-node.build2  size=$SIZE2  sha256=$HASH2
claim: another machine with the rust-toolchain.toml toolchain
  (rustc 1.100.0) running this script at the same commit produces
  the same sha256. A plain cargo build without the remaps produces
  a working binary whose SHA depends on local toolchain patch
  version and paths — verify those builds by source identity.
EOF

echo "=== $RESULT ==="
echo "build1 sha256: $HASH1"
echo "build2 sha256: $HASH2"
echo "manifest: $OUT_DIR/manifest.txt"

[ "$HASH1" = "$HASH2" ]
