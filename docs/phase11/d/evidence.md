# Phase 11, Worker D — evidence

Scope: checklist items 8 (reproducible builds) and 10 (central-service
independence). Repo `~/workspace/sicash/`, HEAD `2741298dac87dcca46cbab42891d6004709ab2a4`
(Phase 10, ADR-057). No remote, no push. Live bootstrap
`147.5.119.52:9333` untouched; nothing launched against it; no mainnet
values decided.

## Item 8 — Reproducible builds: IMPLEMENTED + VERIFIED (same-path rebuilds)

### Deliverable

`scripts/reproducible-build.sh` (new file, this worker only). It builds
the `sicash-node` **debug** profile twice — the artifact actually
deployed to the testnet — each time from a clean **dedicated** target
dir (`CARGO_TARGET_DIR=/tmp/sicash-repro-target` by default), and
compares sha256 hashes. It never touches the repo's shared `target/`
(no `cargo clean` there; the script refuses an unsafe
`CARGO_TARGET_DIR` pointing at it). It uses `cargo --locked`, records
toolchain + commit + `Cargo.lock` hash in a manifest, aborts if
`RUSTFLAGS` is set, and sets `SOURCE_DATE_EPOCH` from the HEAD commit
time.

### Evidence — run 2026-11-28 ~15:45–15:49 +07

Command:

```
./scripts/reproducible-build.sh --out-dir /tmp/sicash-repro
```

Toolchain: `rustc 1.100.0 (0ef1bc386 2026-11-09)`,
`cargo 1.100.0 (3acc79c0c 2026-11-05)`. Source: commit
`2741298dac87dcca46cbab42891d6004709ab2a4`, tracked files clean
(untracked files present: other workers' in-progress scripts, none
referenced by the build). `Cargo.lock` sha256:
`85643d935ef96032b7fc1740a68749e33b9146bf74127d12aa23b3144cda3bcc`.
Total wall time ~3.5 min for two clean builds (build 2: 1m 11s).

Result: **REPRODUCIBLE (byte-identical)** — script exit 0.

| binary | size (bytes) | sha256 |
|---|---|---|
| `sicash-node.build1` | 9,866,968 | `b7e5e62cc62b5dbd8b586707fb9e280c4def4a11cb87c0b9e24360a5303007f2` |
| `sicash-node.build2` | 9,866,968 | `b7e5e62cc62b5dbd8b586707fb9e280c4def4a11cb87c0b9e24360a5303007f2` |

Independently re-verified after the run: `sha256sum` on both files
matches, `cmp` reports identical, and `sicash-node.build1 --version`
prints `sicash-node 0.1.0`. The dedicated target dir
`/tmp/sicash-repro-target` was removed by the script afterwards (default
behaviour); the two binaries + full manifest are kept at
`/tmp/sicash-repro/` and the manifest is copied here as
`docs/phase11/d/repro-build-manifest.txt`.

### Honestly still open (item 8)

- **Different checkout path is NOT claimed reproducible.** rustc
  embeds the crate root path in panic locations, so building the same
  source from a different absolute path changes bytes. The script
  documents this; same-path rebuilds (the claim above) are unaffected.
  A path-independent build would need `--remap-path-prefix` (not
  attempted — needs a decision on the canonical prefix).
- **Release profile not checked.** Only the debug profile was built;
  it is the deployed testnet artifact, so this matches the checklist
  need, but a release-profile claim would need a separate run.
- **Different toolchain / changed `Cargo.lock` is a different input**
  and is expected to change the hash; no cross-toolchain check was run.
- Build warnings observed (pre-existing, not fixed — out of scope):
  `cert_pubkey_matches` never used (`crates/sicash-networking/src/tls.rs:323`),
  unnecessary `mut` (`crates/sicash-node/src/rpc.rs:193,218`).

## Item 10 — Central-service independence: VERIFIED

### Audit method

Code search over the whole workspace (`crates/*/src`, `scripts/`,
`Cargo.toml`/`Cargo.lock`): HTTP client crates, URL strings, IP
literals, socket/DNS calls, telemetry/update checks, env vars read at
runtime, and the faucet implementation. Plus an empirical run (below).

### Findings — external dependencies: NONE in the node run path

- **No HTTP client anywhere.** No `reqwest`/`hyper`/`ureq`/`curl`/
  `surf`/`isahc`/`minreq` in any `Cargo.toml` or `Cargo.lock`; no
  `http://`/`https://` string in any `.rs` file. The full lockfile
  package list (76 entries) is crypto/encoding only: `sha2`,
  `ed25519-dalek`, `curve25519-dalek`, `getrandom`, `rustls`/`ring`/
  `rcgen` (TLS, Phase 10), `serde` (local JSON), plus build-time
  proc-macro crates. No telemetry, update-check, analytics, or
  `User-Agent` string in the code.
- **No hard-coded external host.** The only IP literals in Rust code
  are test fixtures (`10.0.0.1`/`10.0.0.2` in tests) and the Ed25519
  OID `1.3.101.112`. The live bootstrap `147.5.119.52` appears nowhere
  in the repo (code, docs, or scripts). No central registry, no hosted
  API, no DNS resolver crate.
- **Outbound sockets = P2P dial-out only, to operator-supplied
  addresses.** `crates/sicash-networking/src/lib.rs`:
  `PeerAddress::resolve()` (line 127) uses `to_socket_addrs()` — a DNS
  lookup *capability* that only runs on an operator-supplied peer
  hostname; literal-IP addresses (everything the testnet uses)
  resolve without DNS. `TcpNetwork::dial()` (line 955) connects with
  `TcpStream::connect_timeout` to those addresses only, then does the
  mutual-TLS + signed-Hello handshake. `TcpListener::bind` (line 883)
  is the inbound P2P listener. No other `connect` in the run path.
- **Peer sources are local/peer-supplied, never a central service:**
  `bootstrap` from the operator's `config.toml` (default: empty list,
  `crates/sicash-node/src/config.rs:109`), remembered peers in the
  node's own `peers.txt` (`crates/sicash-node/src/node.rs:1016`,
  `save_peers`), and addresses learned by peer exchange
  (`PeerBook::note_learned`, `lib.rs:764`). Defaults are loopback-only:
  listen `127.0.0.1:9333` (`config.rs:107`), RPC `127.0.0.1:9443`
  (`config.rs:62`).
- **RPC is loopback-only by enforcement, not just by default.**
  `crates/sicash-node/src/main.rs:669-671` refuses a non-loopback
  `--rpc-addr`. The CLI's RPC client (`rpc_call`,
  `crates/sicash-node/src/rpc.rs:943`) is hand-rolled HTTP/1.1 over a
  raw `TcpStream` to the operator's own node (default
  `127.0.0.1:9443`, `main.rs:107`); the Unix-socket variant
  (`rpc_call_unix`, `rpc.rs:962`) dials a local socket file.
  `crates/sicash-node/src/signer.rs:150,162` likewise dials only a
  local Unix socket. The node reads no environment variables at
  runtime (`main.rs:185` reads only `argv`).
- **Faucet is local-only — confirmed.**
  `crates/sicash-node/src/faucet.rs:1-49`: "deliberately NOT a network
  service and NOT a protocol feature. It is a CLI command
  (`sicash-node faucet`) that signs a plain `Transfer` from a
  dedicated faucet key" — an ordinary account, rate-limited
  (max 1,000/test-token drip, 24 h cooldown per address, 100,000/day
  cap), state in local `faucet-state.txt`. No faucet transaction type,
  no on-chain faucet account, no network call.
- **Bridge is simulation-only.** `crates/sicash-bridge/src/lib.rs:3`:
  "Simulation/testnet only. No real-value bridge" — no sockets, no
  HTTP, `std` + `ed25519-dalek` only.
- **Scripts:** the only `http://127.0.0.1` uses are the test scripts'
  urllib calls to the *local* RPC (`scripts/local-testnet.sh:298`,
  `scripts/public-testnet-smoke.sh:106`). No `curl`/`wget`/`ssh` to any
  external host in any script. (`scripts/make-public-genesis.sh` was
  not executed; it only assembles a genesis file.)

### Empirical check — 4-node testnet with NO network except loopback

The reproducible-build binary (`/tmp/sicash-repro/sicash-node.build1`)
ran a Phase-A replication of `scripts/local-testnet.sh` (init 4 nodes,
shared genesis, nodes 1–3 bootstrap off node 0 at `127.0.0.1:9333`)
inside `unshare -rn` — a network namespace whose **only** interface is
loopback (`ip link show` lists just `lo`, UP). Run under
`flock /tmp/sicash-testnet.lock`, script at `/tmp/sicash-nonet-phase-a.sh`.

Result: **NONET-PHASE-A PASS.** All 4 nodes finalized height 6 with the
identical state root
`77174c7d1aa85c29029bbb522bab94767a0f812574b2071887121470daeb9185`,
all four processes exited 0. A single node also ran 15 s in the same
namespace beforehand (`run --run-secs 15`, exit 0, RPC on
`127.0.0.1:9443`).

### Honestly still open (item 10)

- The no-network run covered Phase A only (finalize + agree). Phases
  B–D of `local-testnet.sh` (kill/restart/sync, agent end-to-end) were
  not re-run in the namespace; nothing in the code suggests they need
  network, but that was not empirically shown here.
- The DNS capability in `PeerAddress::resolve()` means a node given a
  *hostname* bootstrap entry would query the operator's configured
  resolver. With the testnet's literal-IP bootstrap entries no DNS
  query occurs (proven by the namespace run: no resolver was
  reachable). A hostname bootstrap entry is an operator choice, not a
  node dependency.
- Build time is the one remaining external touch: `cargo build`
  resolves crates from the local registry cache / `Cargo.lock`; a
  first build on a fresh machine would fetch crates from crates.io.
  That is a *build-time* dependency, not a run-time one, and the node
  binary itself needs nothing after it is built.
- The public testnet's bootstrap node is the operator's own machine
  (an operational dependency for peer discovery, not a code
  dependency): a node with an empty bootstrap list and no `peers.txt`
  simply runs alone until the operator gives it a peer address.

## Files produced (this worker only)

- `scripts/reproducible-build.sh` — the reproducible-build process.
- `docs/phase11/d/evidence.md` — this file.
- `docs/phase11/d/repro-build-manifest.txt` — copy of the run manifest
  (hashes, toolchain, source identity).
- `docs/phase11/d/adr-drafts/reproducible-builds.md` — ADR draft for
  the coordinator to number/merge (or reject).

## Untouched, per file ownership

`DECISIONS.md`, `OPEN_QUESTIONS.md`, `ROADMAP.md`,
`MAINNET_READINESS.md`, `Cargo.toml`, `Cargo.lock`, all existing
scripts, all crate sources. No `cargo test --workspace` run (coordinator
owns the full suite); no `cargo clean` on the shared `target/`.
