# Phase 11, Worker E — Recovery / fork procedures exercise (item 11, B3)

- **Status: VERIFIED** for the three exercised scenarios (A, B, C-live)
  on a local testnet, **with procedure gaps found** (G1–G6 below).
  The fork itself was NOT executed (Boss decision; another worker
  prepares the fresh-launch plan). No mainnet values decided.
- **Repo:** `~/workspace/sicash/`, HEAD `2741298`, clean tree, no
  remote, no push. Baseline `cargo test --workspace` 403/403 PASS
  (Phase 10) — not re-run here (coordinator runs the full suite at
  integration); only the version-rejection tests were run, scoped
  (`cargo test -p sicash-consensus -p sicash-networking --lib`).
- **Deliverable script:**
  `scripts/phase11-recovery-exercise.sh` (repo-relative)
  (run directly; it takes `/tmp/sicash-testnet.lock` itself — do NOT
  wrap it in another flock on the same file). Ports 11333+ (P2P) /
  11443+ (RPC), distinct from `local-testnet.sh` (9333/9443).
- **Live bootstrap untouched:** every node ran on 127.0.0.1 with
  ports 11333–11340 / 11443–11448. Nothing targeted 147.5.119.52.
- **Full run logs (copied from /tmp, which is ephemeral):**
  `run1-A-B-only.log` (scenarios A+B), `run2-full-A-B-C.log`
  (A+B+C), `nodeX-wrong-chain.log`, `nodeV2-wrong-version.log`.
  Work dirs were `/tmp/sicash-recovery-67685` (run 1) and
  `/tmp/sicash-recovery-70568` (run 2); both runs were `--keep`.
- **Note on state roots:** with no transactions, empty blocks do
  not change state, so the state root is constant across heights
  within a run (run 1: `a0a05889…`, run 2: `e7011c11…`). The
  root-agreement checks below still compare across nodes at the
  same height, which is the meaningful check; the exercise did
  not test root divergence under transaction load.

## Scenario A — Wrong chain-id rejection, live: PASS

Command (script scenario A, run 2; run 1 corroborates):

    ./scripts/phase11-recovery-exercise.sh --keep --with-v2-bin <v2-bin>

Setup: nodes 0–3 on chain `6001401926297059329` (DEV,
`0x5349434153480001`); nodeX on chain `6001401926297059429`
(DEV+100 — DEV+1 was deliberately avoided because it equals the
public testnet chain id `6001401926297059330`). The two genesis
files differ ONLY in the `chain_id` line (`diff` output in the run
log), same validators (100 stake each) and same funds, so any
rejection is attributable to the chain id alone.

Observed (run 2):

- Main net at height 8 before nodeX started; roots agreed.
- nodeX `status` (live RPC, while connected):
  `chain_id: 6001401926297059429`, `height: 0`,
  `state_root: e7011c11…` (the genesis root), `peers: 1`.
- node0 `status` at the same moment: `chain_id:
  6001401926297059329`, `height: 14`, `peers: 4` — **the
  wrong-chain node DID peer** (see G1).
- Over 30 s of observation: main-net height 8 → 30 → 40,
  roots agreed; nodeX height `'0' → '0'` (never finalized).
- nodeX log: **468 lines** `sync block rejected: finality
  proof: bad precommit signature: signature does not verify`,
  0 `rejected finalized block` lines.
- node0 log: **0** `rejected finalized block` lines — the
  majority side recorded nothing about the wrong-chain peer
  (see G2).

Run 1 (same scenario, no v2 binary): main net 7 → 37 → 48,
nodeX height 0 → 0, **584** `sync block rejected` lines.
Same outcome, reproduced twice.

Verdict: the wrong-chain node is rejected and cannot join, and
the network keeps finalizing — the ADR-056 chain-id check works
live. But the operator-visible symptom is a misleading
signature error on the joiner and silence on the majority (G1,
G2).

## Scenario B — Partition 3+1 and heal: PASS

Command: same script run (scenario B). Partition method:
node 3 was killed, moved to listen port 11340 (an address no
other node knows), its `peers.txt` wiped, and restarted with
NO `--bootstrap`. Nodes 0–2 kept only its old (now dead) port
in their peer books. This is a genuine application-layer
partition with node 3 alive, not merely stopped. (Limit: it
is not a packet blackhole of already-established connections —
see "honestly still open".)

Observed (run 2):

- Pre-partition snapshot, all four converged: height **41**,
  root `e7011c11…`, all agreed.
- Partitioned node3 `status` (live RPC): `height: 41`,
  `state_root: e7011c11…`, `peers: 0` — isolated at the peer
  layer.
- Over 30 s partitioned: majority height 41 → 57 → 64, roots
  agreed; node3 height 41 → 41, root unchanged (`e7011c11…`).
- Heal: node3 killed, listen port restored to 11336, restarted
  with `--bootstrap 127.0.0.1:11333`. It synced to height **64**
  with the same state root as nodes 0–2.

Run 1: pre-partition height 50; majority 50 → 67 → 77; node3
frozen at (50, `a0a05889…`); heal synced to 77, same root.

Verdict: only the 3-node side kept finalizing; the 1-node side
stalled with NO divergent finalized history (its frozen
(height, root) equals the majority's chain at that height —
the point of BFT finality); after healing it synced to the one
finalized chain. The checklist's "do NOT fix a divergence by
re-genesis" posture is vindicated live: a stall heals by
reconnecting, not by restarting with a fresh genesis.

## Scenario C — Wrong PROTOCOL_VERSION rejection: PASS (live + unit)

Live (script scenario C, run 2 only): a second binary was built
in a git worktree at `~/workspace/sicash-v2-worktree` (detached
HEAD 2741298) with BOTH `PROTOCOL_VERSION` constants bumped
1 → 2 (`crates/sicash-core/src/types.rs:697`,
`crates/sicash-networking/src/lib.rs:148`), `nice -n 19` so as
not to disturb the other workers; the worktree is outside the
repo and the main tree is untouched. The v2 node was inited
with the v1 genesis (same chain id — only the version differs)
and dialed the v1 network.

Observed:

- Main-net height 66 → 88; v2-node height `'0'` (never joined).
- v2 log, 4× in 20 s:
  `dial 127.0.0.1:11333 failed: bad hello: I/O error: peer
  closed connection without sending TLS close_notify: ...`
- node0 (v1) log: **0** lines mentioning `hello` or `protocol
  version` — the server side is silent about why it closed.
- The `check_protocol_version` error string (`unsupported
  protocol version …`) appears in NEITHER log (see G3).

Unit tests (scoped, not the full workspace suite):

    cargo test -p sicash-consensus -p sicash-networking --lib
    → exit 0 (580 s wall; dominated by the slow consensus sim
      tests under CPU contention with the parallel v2 build)
    → networking suite: 20 passed, 0 failed, including
      `wrong_protocol_version_hello_is_rejected`
    → consensus suite: passed as part of the overall exit 0
      (cargo exits non-zero if any test fails). Filtered
      confirmation run afterwards:
      `cargo test -p sicash-consensus --lib
      proposal_with_wrong_protocol_version_rejected`
      → `running 1 test`, `test
      engine::tests::proposal_with_wrong_protocol_version_rejected
      ... ok`, `test result: ok. 1 passed; 0 failed; 0 ignored;
      0 measured; 72 filtered out`. (The filtered command also
      chained full-suite re-runs; they were killed after the
      named test passed, as redundant — the combined run above
      already exited 0.)

Verdict: version rejection works live (v2 node never peers,
v1 net unaffected) and is covered by unit tests. But it is
operator-invisible on both sides except for a misleading TLS
EOF error on the dialer (G3).

## Gaps found in the documented procedure (with proposed fixes)

### G1 — Hello carries no chain id: a wrong-chain node peers
(ADR-056 says a node "rejects a block" with the wrong chain id
and "rejects a Hello" with the wrong version — but the Hello
has no chain id, so the chain-id rejection only happens at
consensus, after peering.) Evidence: scenario A, `peers: 1`
on nodeX / `peers: 4` on node0.
Proposed fix: add `chain_id: u64` to the signed Hello and
reject at the handshake with an explicit reason. Draft:
`adr-drafts/draft-hello-chain-id.md`. Wire change — needs a
version-2 decision, not a quiet patch.

### G2 — Wrong-chain rejection is silent on the majority side and
mislabelled on the joiner side
Proposal-path `WrongChainId` is dropped with no log line;
sync-path failure surfaces as `finality proof: bad precommit
signature` (chain-bound vote signatures) 468–584 times in
~30 s — log spam that reads as a signature attack, not a
genesis mistake.
Proposed fix: log proposal rejections with reason (rate-limited
per peer) and add chain-id context to the sync-failure message.
Draft: `adr-drafts/draft-log-version-and-chain-rejections.md`.
Stopgap (no code): record the symptom in DEPLOYMENT_CHECKLIST.md
(see checklist fixes below).

### G3 — Wrong-version rejection is operator-invisible
The v1 side logs nothing; the v2 side logs only a generic TLS
EOF (`bad hello: I/O error: peer closed connection without
sending TLS close_notify`). An operator would chase
certificates/transport, not the version. The
`check_protocol_version` reason string never reaches any log.
Proposed fix: same draft as G2 (surface the handshake reason
on at least one side; log it server-side at warn level).

### G4 — The fork procedure's core step is not executable: no
state-export / fork-genesis tooling
ADR-056: operators "restart from an agreed height and state"
and "balances carried over in the fork's genesis". Nothing
implements that: no command exports state at height H, no
command builds a fork genesis from exported state
(`make-public-genesis.sh` builds from hand-supplied
pubkeys/funds, not from state), and no command verifies a fork
genesis against the agreed (height, state_root). The fork was
correctly NOT executed here (Boss decision), but even after
Boss decides, operators would carry balances over by editing a
text file by hand.
Proposed fix: specify and build export-state + make-fork-genesis
+ verify-fork-genesis tooling, then a dry-run fork exercise on
a local testnet. Draft: `adr-drafts/draft-fork-tooling-gap.md`.
The checklist must not present the fork as executable until
that tooling exists.

### G5 — Checklist §2's joiner check works, but is underspecified
"New nodes' heights and state roots must match the bootstrap
node's. A joiner whose state root differs … has a bad genesis."
Verified live: height/root comparison DOES catch a wrong-chain
joiner (nodeX height 0 while the net advances; roots would
differ once it finalized anything). But the checklist does not
say to compare `chain_id` first (cheaper and decisive), nor
does it name the joiner's visible symptom (G2's sync-rejection
spam).
Proposed fixes for DEPLOYMENT_CHECKLIST.md (coordinator
applies; this worker does not edit the file):
- §2: check the joiner's `status` `chain_id:` against the
  announced chain id before comparing heights/roots.
- §2: note that repeated `sync block rejected: finality proof:
  bad precommit signature` on a JOINER means "wrong genesis",
  not an attack; the majority side shows nothing.
- §3: add partition diagnosis — compare heights/roots across
  ≥2 operators; a lone node frozen at a height with
  `peers: 0` is partitioned, not forked; heal by restoring
  connectivity and letting it sync (scenario B), never by
  re-genesis.
- §3: add a recovery section naming the agreed-height/state
  procedure AND its tooling gap (G4) — do not present the
  fork as executable until the tooling lands.
- §5 (staleness, found while reading): still says Q-21 is
  UNDECIDED, but Q-21 was decided 2026-11-28 (Oracle E2.1.Micro,
  Toronto, bootstrap 147.5.119.52). Update or delete §5.

### G6 — Script bug found and fixed during the exercise
`grep … | head -5 || echo "(no …)"` never prints the fallback:
`head` exits 0, masking grep's non-match. Fixed in the delivered
script (count-based conditionals) and the corrected evidence
block was verified against the kept run-2 logs. The script's
PASS/FAIL logic never depended on those greps.

## What is honestly still open

- **The fork itself** (Boss decision; not executed, correctly).
  Another worker prepares the fresh public launch plan.
- **Fork tooling (G4).** No export-state / fork-genesis /
  verify-fork-genesis commands exist. A dry-run fork exercise
  needs the tooling first.
- **Partition variants not exercised.** This exercise partitioned
  3+1 with equal stake (100 each). A 2+2 split (both sides below
  the 267/400 quorum, so BOTH stall) was not run — it follows
  from quorum arithmetic but was not observed. The partition was
  application-layer (port move + `peers.txt` wipe), not a packet
  blackhole of already-established TCP/TLS connections; the
  consensus consequence (no quorum → stall, heal → sync) is
  verified, the transport's reaction to a blackholed connection
  is not.
- **Diagnosability fixes (G1–G3).** Drafts written; none decided
  or implemented. Until they land, the checklist symptom notes
  (G5) are the stopgap.
- **No mainnet values** decided here (out of scope, per task).
- **Full workspace test suite** not re-run here (coordinator
  runs it at integration). Scoped version-rejection tests only,
  as tasked.
- **No independent review.** Same as Phase 10: everything above
  was tested by the implementer.
