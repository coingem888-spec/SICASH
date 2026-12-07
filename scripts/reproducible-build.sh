#!/usr/bin/env bash
# SICASH reproducible build (Phase 11, item 8).
#
# Builds the `sicash-node` DEBUG binary twice from the same source,
# each time from a clean dedicated target directory, and checks the
# two binaries are byte-identical (same sha256).
#
# Usage:
#   scripts/reproducible-build.sh [--keep-target] [--out-dir DIR]
#
#   --keep-target   do not delete the dedicated target dir at the end
#                   (default: the target dir is removed after the run;
#                   the two built binaries are always kept in OUT_DIR).
#   --out-dir DIR   where to put the two binaries + manifest.txt
#                   (default: /tmp/sicash-repro).
#
# Environment:
#   CARGO_TARGET_DIR  dedicated target dir for BOTH builds
#                     (default: /tmp/sicash-repro-target).
#                     NEVER point this at the repo's shared target/
#                     directory: `cargo clean`-equivalent behaviour
#                     here (rm -rf of the dedicated dir) must not
#                     delete other workers' artifacts.
#   SOURCE_DATE_EPOCH if unset, derived from the git HEAD commit time.
#
# What makes the build reproducible (and what does NOT yet):
#   - Same source tree: the script records `git rev-parse HEAD` and
#     refuses to run on a dirty tree unless SICASH_REPRO_ALLOW_DIRTY=1
#     (a dirty tree is still reproducible, but its content is not
#     identified by the commit hash alone, so the manifest says so).
#   - Same toolchain: rustc/cargo versions are recorded in the
#     manifest. The workspace pins `rust-version = "1.100.0"` and
#     `Cargo.lock` is committed; the build uses `cargo --locked` so
#     dependency versions cannot drift.
#   - Same flags: no RUSTFLAGS are injected; if RUSTFLAGS or
#     CARGO_ENCODED_RUSTFLAGS is set in the environment the script
#     aborts (they would make the build depend on the caller's shell).
#     The workspace sets `[profile.dev] debug = false`, so no
#     debuginfo (which embeds absolute paths) lands in the binary.
#   - Same paths: both builds run from the same checkout, so any
#     path embedded by rustc (e.g. panic locations) is identical.
#     Building from a DIFFERENT checkout path is NOT claimed
#     reproducible by this script (rustc embeds the crate root path);
#     that is the known remaining gap, see manifest "open" notes.
#   - No timestamps: rustc does not embed build timestamps in the
#     binary, and SOURCE_DATE_EPOCH is set from the commit time for
#     any tool that does consult it.
#
# Exit 0 when the two hashes match, 1 otherwise (or on build error).
# The manifest (manifest.txt in OUT_DIR) records the exact commands,
# toolchain, source identity, and both hashes either way.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/sicash-repro-target}"
OUT_DIR="/tmp/sicash-repro"
KEEP_TARGET=0

while [ $# -gt 0 ]; do
    case "$1" in
        --keep-target) KEEP_TARGET=1; shift ;;
        --out-dir) OUT_DIR="$2"; shift 2 ;;
        --help|-h)
            sed -n '2,40p' "$0"
            exit 0
            ;;
        *) echo "reproducible-build.sh: unknown argument '$1'" >&2; exit 2 ;;
    esac
done

# Safety: never let the dedicated target dir be the repo's shared
# target/ (or the repo root itself). A rm -rf here must be harmless.
case "$TARGET_DIR" in
    "$ROOT/target"|"$ROOT/target/"*|"$ROOT"|"$ROOT/"|"/"|"")
        echo "reproducible-build.sh: refusing unsafe CARGO_TARGET_DIR '$TARGET_DIR'" >&2
        exit 2
        ;;
esac

# cargo lives in ~/.cargo/bin on the dev VM; a plain shell may not
# have it on PATH. Add it if needed (no-op elsewhere).
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# A caller-set RUSTFLAGS would silently change the artifact.
if [ -n "${RUSTFLAGS:-}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
    echo "reproducible-build.sh: RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS is set in the environment;" >&2
    echo "  unset it for a reproducible build (it would make the binary depend on the caller's shell)." >&2
    exit 2
fi

RUSTC_VERSION="$(rustc --version)"
CARGO_VERSION="$(cargo --version)"
COMMIT="$(cd "$ROOT" && git rev-parse HEAD)"
COMMIT_TIME="$(cd "$ROOT" && git log -1 --format=%ct)"
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$COMMIT_TIME}"
LOCK_HASH="$(sha256sum "$ROOT/Cargo.lock" | cut -d' ' -f1)"
if [ -n "$(cd "$ROOT" && git status --porcelain --untracked-files=no)" ]; then
    if [ "${SICASH_REPRO_ALLOW_DIRTY:-0}" != "1" ]; then
        echo "reproducible-build.sh: working tree has tracked modifications; set SICASH_REPRO_ALLOW_DIRTY=1 to proceed anyway." >&2
        echo "  (A dirty tree is reproducible too, but the commit hash alone no longer identifies the source.)" >&2
        exit 2
    fi
    TREE_STATE="dirty-tracked (SICASH_REPRO_ALLOW_DIRTY=1)"
else
    TREE_STATE="clean (tracked files)"
fi
UNTRACKED="$(cd "$ROOT" && git status --porcelain --untracked-files=normal | grep '^??' || true)"
if [ -n "$UNTRACKED" ]; then
    # Untracked files (e.g. other workers' in-progress scripts) do not
    # enter the build unless referenced by tracked manifests, but they
    # are recorded so the manifest is honest about the tree.
    TREE_STATE="$TREE_STATE; untracked files present"
fi

mkdir -p "$OUT_DIR"
export CARGO_TARGET_DIR="$TARGET_DIR"
export CARGO_TERM_COLOR=never

build_once() {
    local n="$1"
    # Progress goes to stderr: stdout must carry ONLY the hash,
    # because the caller captures it with $(...).
    echo "=== build $n: rm -rf $TARGET_DIR && cargo --locked build -p sicash-node ===" >&2
    rm -rf "$TARGET_DIR"
    (cd "$ROOT" && cargo --locked build -p sicash-node) >&2
    cp "$TARGET_DIR/debug/sicash-node" "$OUT_DIR/sicash-node.build$n"
    sha256sum "$OUT_DIR/sicash-node.build$n" | cut -d' ' -f1
}

HASH1="$(build_once 1)"
HASH2="$(build_once 2)"

if [ "$KEEP_TARGET" -eq 0 ]; then
    rm -rf "$TARGET_DIR"
fi

SIZE1="$(stat -c%s "$OUT_DIR/sicash-node.build1")"
SIZE2="$(stat -c%s "$OUT_DIR/sicash-node.build2")"
VERSION_OUT="$("$OUT_DIR/sicash-node.build1" --version 2>&1 || true)"

if [ "$HASH1" = "$HASH2" ]; then
    RESULT="REPRODUCIBLE (byte-identical)"
else
    RESULT="NOT REPRODUCIBLE (hashes differ)"
fi

cat > "$OUT_DIR/manifest.txt" <<EOF
SICASH reproducible build manifest (Phase 11, item 8)
=====================================================
result: $RESULT
date (UTC): $(date -u +%Y-%m-%dT%H:%M:%SZ)
repo: $ROOT
commit: $COMMIT
tree state: $TREE_STATE
untracked files:
$UNTRACKED
Cargo.lock sha256: $LOCK_HASH
rustc: $RUSTC_VERSION
cargo: $CARGO_VERSION
SOURCE_DATE_EPOCH: $SOURCE_DATE_EPOCH
profile: dev (debug = false, per workspace Cargo.toml)
commands (run twice, each from a clean dedicated target dir):
  rm -rf \$CARGO_TARGET_DIR
  CARGO_TARGET_DIR=$TARGET_DIR cargo --locked build -p sicash-node
target dir: $TARGET_DIR
binary 1: sicash-node.build1  size=$SIZE1  sha256=$HASH1
binary 2: sicash-node.build2  size=$SIZE2  sha256=$HASH2
binary --version output: $VERSION_OUT
open / not claimed:
  - Builds from a DIFFERENT checkout path are not claimed
    byte-identical: rustc embeds the crate root path in panic
    locations, so a different absolute source path changes bytes.
    Same-path rebuilds (this script's claim) are unaffected.
  - A different toolchain version or a changed Cargo.lock is a
    different build input and is expected to change the hash.
  - The release profile was not checked; the debug profile is the
    artifact actually deployed to the testnet.
EOF

echo "=== $RESULT ==="
echo "build1 sha256: $HASH1"
echo "build2 sha256: $HASH2"
echo "manifest: $OUT_DIR/manifest.txt"

[ "$HASH1" = "$HASH2" ]
