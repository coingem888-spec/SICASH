# ADR draft (Worker D, Phase 11, item 8) — Reproducible builds for sicash-node

Status: DRAFT (for the coordinator to number and merge, or reject).

## Context

Until Phase 11 there was no documented way to check that a deployed
`sicash-node` binary matches the source it claims to come from. An
operator (or a third party verifying a testnet binary) had only the
builder's word. The debug profile is the artifact actually deployed to
the testnet.

## Decision

- `scripts/reproducible-build.sh` is the canonical reproducibility
  check: two clean builds of `cargo --locked build -p sicash-node`
  from the same checkout, each in a fresh dedicated target dir
  (`CARGO_TARGET_DIR`, default `/tmp/sicash-repro-target`), with the
  resulting sha256 hashes compared. Exit 0 iff byte-identical.
- The script records the full build identity in a manifest
  (commit, tree state, `Cargo.lock` sha256, rustc/cargo versions,
  `SOURCE_DATE_EPOCH` from the commit time, both hashes).
- The script never touches the repo's shared `target/` and refuses an
  unsafe `CARGO_TARGET_DIR`; it aborts if `RUSTFLAGS` is set.

## Verified (2026-11-28, commit 2741298, rustc/cargo 1.100.0)

Two clean debug builds are byte-identical:
sha256 `b7e5e62cc62b5dbd8b586707fb9e280c4def4a11cb87c0b9e24360a5303007f2`
(9,866,968 bytes each). Full manifest:
`docs/phase11/d/repro-build-manifest.txt`.

## Consequences / known limits (stated, not hidden)

- Same-path rebuilds only. rustc embeds the crate root path in panic
  locations, so a different checkout path changes bytes. A future
  step (needs a decision) is `--remap-path-prefix` with a canonical
  prefix, which would make cross-path builds comparable.
- Release profile not checked; only the debug profile is claimed.
- A different toolchain version or `Cargo.lock` is a different input
  and is expected to change the hash.
