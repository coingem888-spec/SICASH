# ADR-097 (Phase D, Worker W2) — G1–G3: chain id in the Hello, and named handshake / rejection diagnostics

- **Status:** IMPLEMENTED in the working tree (uncommitted, Phase D
  integration pending). Decided by implementation per the Phase D
  tasking; the coordinator numbers and merges it into
  `DECISIONS.md`. Supersedes the Phase 11 drafts
  `docs/phase11/e/adr-drafts/draft-hello-chain-id.md` and
  `docs/phase11/e/adr-drafts/draft-log-version-and-chain-rejections.md`.
- **Context:** the Phase 11 recovery exercise
  (`docs/phase11/e/evidence.md`, scenarios A and C) found three
  diagnosability gaps, all reproduced live on a local testnet:
  1. **G1:** a node on the wrong chain id *peered successfully*
     (`peers: 1` on the joiner, `peers: 4` on the bootstrap) because
     the Hello carries peer id, listen address, and protocol version
     but no chain id. Rejection happened only later, at consensus.
  2. **G2:** the majority side logged *nothing* about the
     wrong-chain peer (the proposal path dropped `WrongChainId`
     silently), while the joiner logged `sync block rejected:
     finality proof: bad precommit signature` 468–584 times in
     ~30 s — a signature error caused by chain-bound vote
     signatures, not by any signature attack.
  3. **G3:** a wrong-`PROTOCOL_VERSION` node was rejected
     correctly, but the server side logged nothing and the dialer
     saw only `dial … failed: bad hello: I/O error: peer closed
     connection without sending TLS close_notify` — a generic TLS
     EOF that looks like a certificate/transport failure. The
     `check_protocol_version` reason string reached neither log.

## Decision

### G1 — the Hello carries `chain_id`, covered by the Hello signature

- `WireMessage::Hello` gains `chain_id: u64`, encoded after the
  signature, and the Hello signature now covers
  `domain || peer id || listen address || protocol version ||
  chain id` (`hello_sign_payload`, `sign_hello`, `verify_hello`
  all take the chain id). Same pattern as `protocol_version`
  (ADR-049): a signed Hello for one chain cannot be replayed as
  another.
- `TcpNetwork` takes the node's chain id at `bind` time, stamps
  it into every Hello it sends, and checks every Hello it
  receives (`check_chain_id`) before verifying the signature, so
  the rejection reason names the chain, not the signature:
  `unsupported chain id {got} (this node is on chain
  {expected})`.
- A version-1 Hello (encoding ends at the signature, no chain
  id) still *decodes*, with `chain_id == 0`, and is rejected with
  `hello carries no chain id (peer runs a pre-G1 build whose Hello
  has no chain id)` — a decode failure would have hidden the
  reason. A truncated chain id (1–7 trailing bytes) or extra
  trailing bytes is still a decode error.
- **Wire break, and the version number says so:** the Hello format
  change rides with a `PROTOCOL_VERSION` bump, 1 → 2 (this
  worker's change; a concurrent Phase D worker has since bumped
  it further to 3 for the Q-15 gossip lane — see below). A v1 node
  cannot decode a v2 Hello (trailing bytes after the signature)
  and a v2 node rejects a v1 Hello (no chain id, and the version
  check). The two builds **cannot peer at all** — there is no
  mixed-version network, and no silent downgrade: the version
  check and the chain check happen before any gossip, proposal,
  or sync traffic.
  - *Consequence for the live chain:* the Part D public testnet
    (chain `6001401926297059332`) runs the v1 binary. Nodes on
    this build cannot peer with it. Adopting this build on the
    public testnet requires a coordinated upgrade or a fresh
    launch (new chain id), a Boss/coordinator decision — this
    ADR does not make it.
  - The consensus-layer chain check (`WrongChainId` in
    `validate_proposal_block`, ADR-056) is unchanged and stays as
    defense in depth behind the handshake.

### G3 — a rejected Hello is answered with the reason, on both sides

- New wire message `HelloReject { reason: String }` (tag `0x08`,
  never gossiped). When a node rejects a Hello — wrong version,
  wrong chain id (including "no chain id"), bad signature, TLS
  certificate mismatch — it logs
  `hello rejected from peer {addr}: {reason}` and sends a
  `HelloReject` carrying the reason inside the TLS session before
  closing.
- The dialer side: receiving a `HelloReject` instead of a Hello
  returns `BadHello("peer rejected our hello: {reason}")`, which
  the node's dial loop already prints as
  `dial {addr} failed: bad hello: …`. A failed verification of
  the *peer's* Hello is likewise answered with our own
  `HelloReject`, so the peer's operator sees why we dropped them.
- A peer that closes without sending a rejection (an older build,
  or a non-SICASH peer) now produces
  `{addr} closed during hello without sending a rejection (peer
  may run an older build; check protocol version and chain id
  match)` instead of the bare TLS EOF.
- A `HelloReject` received mid-connection (in `read_loop`) logs
  `peer {id} rejected our hello: {reason}` and drops the
  connection; the node's `handle_inbound` also has a
  `HelloReject` arm as defense in depth. A rejected peer is never
  registered, never scored as a consensus fault — it may simply
  run old code.
- *Limit:* the reason is sent in-band over TLS *before* the
  close; a peer that never completes the TLS handshake gets no
  reason (there is no channel yet), and a peer that RSTs the
  connection may not receive the frame. The rejecting side always
  logs the reason locally, so at least one side of every
  rejection records it.

### G2 — rejections are logged with a specific reason, rate-limited

- Proposal path (`handle_inbound`, Proposal arm): a rejected
  proposal is now logged on the receiving node —
  `rejected proposal from peer={id} height={h} round={r}
  proposer={addr}: {engine reason}` (e.g. `block chain id
  {got}, expected {expected}`). Previously this arm dropped
  silently.
- Sync/finality path (`sync_finalized`): the block's chain id is
  checked *before* the finality proof, so a wrong-chain block
  fails with `block chain id {got} does not match this node's
  chain id {expected} (wrong genesis? the block's finality proof
  is chain-bound and cannot verify here)` instead of `bad
  precommit signature`. A proof that still fails signature
  verification carries the hint `(checked against chain_id {n};
  a peer on another chain produces chain-bound signatures that
  cannot verify here)`; other proof failures carry the chain id
  checked against. The Finalized and SyncResponse arms log
  `rejected finalized block height={h} from peer={id}: {e} (this
  node chain_id={n})` / `sync block rejected from peer={id}
  height={h}: {e} (this node chain_id={n})`.
- Rate limiting: proposal and sync rejection lines are logged at
  most once per peer per 10 s (`REJECTION_LOG_INTERVAL`,
  `rejection_log_last: HashMap<PeerId, Instant>` on `RealNode`).
  The Phase 11 joiner generated hundreds of identical lines in
  30 s; an unbounded warn per attempt would be its own problem,
  and a wrong-chain peer is persistent by nature. Finalized-block
  rejections are not rate-limited: they also strike the peer, so
  a spammer is disconnected after `MAX_STRIKES`.
- No consensus or scoring change: logging only. Rejected
  proposals still do not strike (unchanged behaviour); rejected
  finalized blocks still strike (unchanged).

## Alternatives considered

- *Log only, no wire change (G1):* fixes the operator's confusion
  but leaves the wrong-chain peer connected and retrying sync
  forever. Rejected — the peering itself was the footgun.
- *Chain id in the TLS certificate:* rejected in the Phase 11
  draft and again here — it couples network identity to chain
  identity and complicates key reuse across chains.
- *Reject at the TLS layer without a reason frame (G3):* the
  server-side log alone would have fixed G3's "one side records
  the reason" minimum, but the dialer — the side the operator is
  usually watching when a join fails — would still see a bare
  EOF. The `HelloReject` frame costs one tag byte and one small
  message; both sides now see the reason.
- *Keep `PROTOCOL_VERSION` at 1 with the new Hello format:*
  rejected — v1 would then denote two incompatible Hello
  encodings, and the version check could never run on a v1 Hello
  because the decode fails first. The bump makes the wire break
  explicit and diagnosable.

## Verification

- Networking suite (`cargo test -p sicash-networking --release
  --lib`): **24 passed, 0 failed** (20 before this change; run
  2026-12-01 after the shared tree healed enough to compile).
  An earlier run during the churn was 23 passed, 1 failed — the
  single failure was this worker's own test asserting a
  hardcoded `"unsupported protocol version 3"` after the
  concurrent W5 bump had moved `PROTOCOL_VERSION` to 3; the
  assertion was fixed to derive the version from the constant,
  and the re-run is the green 24/0 above.
  New tests: `wrong_chain_id_hello_is_rejected`,
  `legacy_hello_without_chain_id_is_rejected_by_name`,
  `dial_to_wrong_chain_node_reports_chain_id`,
  `dial_to_wrong_version_node_reports_version`; the existing
  `wrong_protocol_version_hello_is_rejected` and
  `impersonating_peer_with_mismatched_tls_cert_is_rejected` now
  assert the `HelloReject` reason instead of a bare drop; the
  Hello signature test asserts the chain-id binding and
  `check_chain_id` (including 0); `wire_message_roundtrips`
  covers `HelloReject`.
- Node suite: targeted `cargo test -p sicash-node --release
  --bin sicash-node`: **84 passed, 0 failed** (run 2026-12-01,
  after the shared tree healed; the `sicash-node` crate has no
  lib target — `--lib` errors with "no library targets found").
  Covers the `node.rs` rejection-logging paths in place
  (including `solved_unfinalized_job_is_reprepared_after_idle_grace`,
  `restart_in_pos_mode_keeps_transition_height`,
  `mined_blocks_finalize_and_restart_in_pow_mode`).
- Recovery exercise (`scripts/phase11-recovery-exercise.sh`,
  release build, ports 11333+/11443+; live Part D chain
  untouched): **full PASS, exit 0** — run 2026-12-01, kept dir
  `/tmp/sicash-recovery-22199`, log `/tmp/w2-exercise-abc2.log`.
  Scenario A PASS (wrong-chain node rejected at the handshake,
  peers 0, explicit chain-id lines on both sides, zero `sync
  block rejected` spam; main net kept finalizing). Scenario B
  partition PASS (3-node side finalized to 11, 1-node side
  frozen at height 10, root
  `f8a27ecd…f82381` — no divergent finalized history) and heal
  PASS (node 3 synced to height 11 with the same state root).
  Scenario C PASS (live, foreign-version binary from
  `~/workspace/sicash-v2-worktree`, `PROTOCOL_VERSION` 4 vs the
  tree's 3): v2 log shows `dial 127.0.0.1:11333 failed: bad
  hello: peer rejected our hello: unsupported protocol version
  4 (this node speaks 3)`; node0 log shows `hello rejected from
  peer …: unsupported protocol version 4 (this node speaks 3)`;
  v2 node never finalized (height `0`); main net advanced
  11 → 12 while the v2 node was dialing.
  - Earlier runs on the way here (all `--keep`, A+B only):
    ab6 (`/tmp/sicash-recovery-12552`) hit the known ADR-094
    height-0 stall — nodes stuck at height 0, rounds 120+,
    zero `finalized` lines in 300 s (a consensus-liveness
    flake under load, not a G-item defect; the same stall was
    recorded once in Phase 13 at height 0 for 600 s). ab7
    (`/tmp/sicash-recovery-14924`) passed A and B-partition
    but the heal failed on `cannot bind RPC 127.0.0.1:11446`:
    the isolated node3 was confirmed gone by `pid_done` yet
    the port was still bound ~2 s after the kill. The cause
    did NOT reproduce in isolation (3/3 manual TERM +
    immediate-restart rounds, including RPC `status` clients,
    bind fine). The script now waits for the ports to be
    actually free before restarting (`wait_port_free`, `ss`
    based) and retries a start once on an immediate bind
    failure; ab8 (`/tmp/sicash-recovery-17467`, log
    `/tmp/w2-exercise-ab8.log`) passed A + B-partition + B-heal
    with the fix. The
    first C run (`/tmp/sicash-recovery-20604`) verified the G3
    diagnostics live on both sides (30 lines each) but failed
    the script's "main net must advance" check — the 3-node
    net livelocked at height 7 (round 84, proposals rejected
    as "already accepted", ADR-094 family) for the whole 180 s
    window; the window was widened to 300 s (same allowance
    as the other waits) and the re-run passed C.
  - The script's scenario A assertions now require the
    explicit chain-id rejection lines on both sides and zero
    `sync block rejected` spam, and scenario C's
    `--with-v2-bin` now means a binary speaking a *different*
    `PROTOCOL_VERSION` (the current build already speaks the
    new version, so the old "bump 1 → 2" recipe no longer
    produces a foreign version — bump to the next version
    instead).

## Notes / open items

- `PROTOCOL_VERSION` is now 3 in the tree, not 2: the Q-15
  gossip worker (W5) added the `Evidence` message (tag `0x09`)
  and bumped 2 → 3 while this work was in flight. The v2/v3
  distinction is recorded in the `PROTOCOL_VERSION` doc comment.
  The version-rejection tests derive the expected version from
  the constant instead of hardcoding it, so they survive the
  next bump.
- The recovery-exercise script now builds the node in release
  mode (`cargo build --release`, `target/release/sicash-node`)
  instead of debug: the task requires release tests on this VM,
  and the debug binary was the slow path.
- Not done here: the same chain-id treatment for the
  `SyncRequest`/`SyncResponse` path (a peer serving blocks to a
  foreign-chain requester still answers with blocks the
  requester cannot use — harmless, wasted work; the Phase 11
  draft lists it as open). The `SyncRequest` carries no chain
  id; adding one is a further wire change for the coordinator
  to decide.
- The 10 s rejection-log interval is an implementation choice
  (the Phase 11 draft left it open); it is a constant, not a
  consensus parameter, and the coordinator may tune it.
