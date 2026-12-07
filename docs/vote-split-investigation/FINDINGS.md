# Vote-split investigation — findings

> Companion files: `code-analysis.md` (root-cause candidates, code locations),
> `log-forensics.md` (re-measured live state), `vote-split-testnet.sh`
> (reproducible 2-node testnet).

## Summary (coordinator, 2026-12-02)

- **Live Part D chain:** stalled at height 732 since block 731 finalized
  2026-12-01 18:27:17 UTC (01:27:17 +07 2026-12-02). Both nodes agree on
  height 732 / state root `e03c7c12…`, peers 1/1, **no fork**. Stall is
  ~11 h at the time of writing. Watchdog restarted the VM node 10+ times
  overnight; every restart failed identically.
- **Root cause (proven in code, supported by logs):** gossip dedup by block
  hash only + per-node-per-round first-seen-wins + both nodes proposing
  their own block first every round. Each node prevotes its own block
  (2,425 vs 2,335, both < quorum 3,174), nil-precommits, advances — a
  permanent 51/49 livelock. The peer's re-proposals are dropped by gossip
  after first sight, so the round-jump escape can never fire for the blocks
  in play. Restarts fail identically via the round-gap trap (VM restarts
  at round 0, RandomX warmup ~30–48 s, jumps to a stale round, its votes
  are `WrongRound` forever after).
- **Fix (ADR-106, commit `ec84fa7`):** (a) proposal gossip identity is now
  (block hash, round), so a re-proposal at a new round reaches the engine;
  (f) randomized PoW proposal delay, uniform in [0, 1000 ms) per round —
  the earlier node wins the round and both prevote the same block.
  (a) alone was **measured insufficient** (stuck at height 2 for 413 s).
  Engine first-seen rule, wire format, vote rules, outsider-mining rule
  unchanged — **not wire/consensus-breaking**, but liveness needs ALL
  validators on the fix, so it lands with a fresh launch, never by upgrade.
- **Verification:** 4 new regression tests (fail without the fix, pass with
  it); local 2-node testnet (2425/2335, S=100,000/H=43,200, both mining):
  unmodified HEAD reached height 42 with 10 stalls >60 s (longest 606 s);
  (a)+(f) reached height 262 with 0 stale-job retirements and no
  consensus wedge. Full release suite 585 passed / 0 failed / 1 ignored.
  Coordinator independently re-ran all 4 new tests in release mode: pass.
- **Status:** investigation complete. **Nothing has been launched.** The
  fresh launch below needs Boss's separate approval.

## Root cause — verdicts

| Hypothesis | Verdict | Evidence |
|---|---|---|
| (a) Competing proposals split precommits 1–1 (vote-split) | **Ruled in — the mechanism** | Code: first-seen-wins per node per round (`engine.rs:1033-1039`); prevote own block, nil precommit (`engine.rs:1241-1252`); quorum 3,174 unreachable at 2,425 vs 2,335. Logs: 31× `own proposal rejected: a different proposal … already accepted`, all stall-specific, 31 distinct hashes; zero before the stall. |
| (b) Lock state lost on restart / never set | **Ruled out** | Lock is set only in `take_precommit` (`engine.rs:1206`), cleared only on height advance (`engine.rs:1490`); no lock ever forms without a polka first, and no polka can form in the split. No persistence exists, but there is nothing to persist. |
| (c) Round timing/timeouts, both nodes propose | **Ruled in — enabler** | Rounds are local `u32`, 2 s fixed timeout (`node.rs:68`, `:1226`); no round sync; votes never jump rounds (`WrongRound`, `engine.rs:1290-1298`); `highest_round_seen` only lets a node propose its *own* block at the network round (`node.rs:1403-1408`). |
| (d) DAA difficulty too high | **Ruled out (quantified)** | ASERT from genesis + block-731 timestamps (recovered from chain.log): D_real ≈ 4,120, k = 12, ~4,096 hashes/solution — ~1–2 min per solution combined. A demo mine solved a valid height-733 candidate in 29.65 s. High difficulty would help convergence anyway (a node that cannot solve holds no proposal and accepts the peer's block). |
| (e) Timestamp / MTP rejection | **Layer 1 ruled out; Layer 2 ruled out by measurement** | MTP: 2 rejections only, both at launch; zero in the stall window. Future-drift nil-prevote (120 s policy, `time.rs:129-131`): wall clocks compared live 2026-12-02 ~05:32 UTC — skew ≤ ~3 s. No NTP fix needed. |
| (f) Gossip dedup seals the escape (strongest finding) | **Ruled in — the core mechanism** | Gossip identity is block hash only (`networking/src/lib.rs:539-540`); `handle_inbound` drops seen proposals before the engine sees them (`node.rs:1843-1845`); each node re-proposes the SAME block every round (`node.rs:1324-1340`). One acceptance chance per block hash; after first sight the peer's block can never be accepted in any later round. |
| Miner-idle (ADR-095 class) | **Aggravator on live, not the cause** | Live binary predates ADR-095, so the bootstrap miner may still be idle-deadlocked (documented at height 179); VM miner mostly idle now (2% lifetime CPU). But proposals ARE produced (31 rejections prove it) — the blockage is at finalization, not proposal generation. HEAD's 30 s re-job makes splits transient, not permanent. |
| Fork / evidence gossip / timeout backoff | **Ruled out** | Both nodes identical height/root (no fork); no double-signs between honest nodes; ROUND_TIMEOUT is a constant 2 s, no backoff. |
| Votes themselves | **Not directly observable** | Zero prevote/precommit/vote lines in any log (bootstrap journal, VM log, agent.log). Vote-split is inferred from proposal collisions + quorum arithmetic, not observed in votes. Vote-level logging is a recommended follow-up (see §8 of `log-forensics.md`). |

## Fresh-launch plan (Part E — suffix 0x05 — NEEDS BOSS APPROVAL, nothing launched)

- **New chain id:** `6001401926297059333` (suffix `0x05`,
  `0x5349434153480005`, new constant `PUBLIC_TESTNET_CHAIN_ID_4` in
  `crates/sicash-core/src/types.rs` + pinning test, mirroring the Part D
  pattern). Part D chain id `...9332` is abandoned at final height 732,
  root `e03c7c12…`; no state, token, or validator carries over.
- **Binary:** commit `ec84fa7` (ADR-106 fix) + a chain-id-constant commit
  on top (to be made at launch time, local only). Record its SHA256 and
  verify `cargo test --workspace --release` green before deploying.
- **Genesis params — UNCHANGED:** epoch 1,440 blocks, pool 14,384/epoch,
  halving 730 epochs, burn 500/solution, transition H=43,200 / S=100,000,
  min bond 1,000, cap 100. Same genesis script
  (`scripts/make-public-genesis.sh`) and genesis check as Part D.
- **Host:** same Oracle host 147.5.119.52. Archive the Part D chain.log +
  genesis on the host first (`/home/ubuntu/sicash-partd-archive/`,
  mirroring the Part C archive), then wipe the datadir and redeploy.
  Remember the Part D deploy fix: `init` writes
  `listen_addr 127.0.0.1:9333` — sed to `0.0.0.0:9333` before (re)start.
- **Launch sequence (mirror Part D):** bootstrap mines and finalizes
  alone first (verify: height advancing, `healthy: true`, bonded math
  `100 + 5×height`); then VM node joins via tunnels 19333/19443
  (keepalives required), faucet 1,000,000, VM bond 1,000; verify both
  nodes healthy, same height/root, then hand over to the watchdog.
- **Watchdog MUST be updated at launch:** the cron body pins the Part D
  binary path + SHA256 `ef587028…` — point it at the new binary + new
  SHA256 and reset `watchdog-state.txt`, or it will restore the WRONG
  binary. Known watchdog quirk to fix while there: the VM node's
  `seconds_since_last_block` resets on restart (≈ uptime), so the >600 s
  rule fires ~10 min after every restart regardless of chain state —
  use the bootstrap's counter (real) as the stall signal instead.
- **Separate defect found during forensics (fix at launch, not a
  blocker):** the bootstrap's agent loop is spinning ~10 failed
  `task_created` lines/s (`unknown sender fdeeafd4…`, agent.log 133 MB
  and growing ~1.9 KB/s) — start the bootstrap WITHOUT `--agent` (as
  the VM node already runs) or fix the sender; do not carry the spam
  loop onto the new chain.
- **Verification at launch (same bar as Part D):** bootstrap finalizes
  alone; bonded math EXACT; both nodes healthy, same root; chain
  advances past height 732-equivalent without a >10 min stall in the
  first hours (the fix's testnet showed no consensus wedge to height
  262). Q-22, unbonding terms, and all other open items are NOT decided
  by this launch.

## Fix (worker)

Fix-implementation worker, 2026-12-02. Repo HEAD `4606762`, local only.
The live Part D chain was not touched: no live node restarts, no bootstrap
changes, no live `chain.log` edits, no fork attempts on live data. All
testnets ran in separate local datadirs under
`~/workspace/sicash-vote-split-runs/` (never `~/workspace/sicash-vm-join`,
never the Part C datadir/binary).

### Step 0 — live clock check (2026-12-02 ~05:32 UTC)

- VM `date -u +%s` = `1796189529`; bootstrap (SSH
  `ubuntu@147.5.119.52`) = `1796189532`; VM again `1796189532`
  (SSH round-trip ~2.5 s). **Clock skew ≤ ~3 s.**
- Consequence: the Layer 2 suspect (`is_too_far_in_future`,
  `MAX_FUTURE_DRIFT_SECS = 120` in `crates/sicash-consensus/src/time.rs`)
  is **ruled out** — a >120 s skew would be needed for it to make a node
  prevote NIL instead of a peer's block. No NTP fix needed; the 120 s
  policy is unchanged.
- Height-731 header timestamp recovered from a read-only copy of the VM
  chain log (header timestamp at payload offset 120): genesis
  `1796120164`, height 731 `1796149614` (2026-12-01 18:26:54 UTC),
  Δt = 29,450 s → ASERT D_real ≈ 4,120, k = 12, ~4,096 hashes/solution.
  Confirms the code-analysis DAA estimate (k = 11–12); **DAA is ruled out**
  as the stall cause.

### Root cause (verified in code)

Gossip dedup by block hash only (`GossipId::Proposal(p.block.hash())`,
`crates/sicash-networking/src/lib.rs:539-540`) + `handle_inbound`
dropping already-seen proposals before the engine sees them
(`crates/sicash-node/src/node.rs:1843-1845`) + per-node-per-round
first-seen-wins (`crates/sicash-consensus/src/engine.rs:1033-1039`) +
both nodes proposing their own block first every round. Each node
prevotes its own block (2,425 vs 2,335, both < quorum 3,174), nil-
precommits, advances — permanent livelock, no fork. Restarts fail
identically via the round-gap trap (VM restarts at round 0, RandomX
warmup ~30–48 s, jumps to a stale round, votes rejected as WrongRound
forever). The live binary predates ADR-095, so no fresh hashes ever
arrive there; on HEAD the ADR-095 30 s re-job makes splits transient
rather than permanent, but the per-height stall remains.

### Fix chosen — (a) + (f) (ADR-106)

**(a) Round in the proposal gossip identity:**
`GossipId::Proposal(block_hash, round)` — a re-proposal at a NEW round
reaches the engine. The engine's per-round first-seen rule is NOT
weakened (it is the safety property).

**(a) alone was measured INSUFFICIENT and is stated as such.** On the
local 2-node testnet the (a)-only binary stuck at height 2 for 413 s
(~200 rounds): re-proposals DID reach the peer engine every round (38
`rejected proposal` lines per node — the dedup seal was open), but every
one was rejected as `DuplicateProposal` because each node still fed its
own block to its own engine first in every round. Both nodes tick every
100 ms with 2 s rounds and started together, so tick phases stay aligned
forever and the pre-act inbox window never opens. In the live regime
(k = 12, ~3 min/solution) part (a) would likely have sufficed via
solve-time asymmetry + the 30 s re-job, but that is not a fix — hence
part (f).

**(f) Randomized PoW proposal delay (the stronger option):** in PoW mode
only, a node waits a per-round random delay before proposing its own
solved block: `pow_propose_delay(seed, height, round)`, uniform in
[0, 1000 ms), deterministic splitmix64 mix of the node's per-process
OS-entropy seed and the (height, round), drawn fresh every round. The
delay is below `ROUND_TIMEOUT` (2 s), so a node with no peer proposal
still proposes within the round. With independent per-round delays, the
earlier node's proposal reaches the peer before the peer's delay expires
(transit ~1 ms local, ~100 ms over the live tunnel, vs delays spread
over 1,000 ms); the peer accepts it (it holds no proposal yet) and both
prevote the same block; the loser then drops its competing job on its
own engine's `DuplicateProposal` rejection in `act()`. A round splits
only when the two delays fall within one transit of each other (~0.2%
per round local, ~19% per round at 100 ms transit); the next round
re-draws — expected resolution ~1 round. Same idea as Raft's randomized
election timeouts. Local timing policy, not consensus: nodes may run
different jitter ranges without forking; engine, wire format, vote
rules, outsider-mining rule unchanged. PoS mode untouched (designation
already prevents the race).

### Alternatives rejected (see ADR-106 for full reasoning)

- **(b) Full designated proposer in PoW mode** — breaks the tested
  Phase 13 contract rule that an outsider miner (never bonded, not in
  the validator set) may propose
  (`pow_proposal_from_non_designated_miner_accepted`, `engine.rs:2750`);
  chicken-and-egg vs ADR-064 auto-bonding. Deterministic alternative
  recorded for a Boss/coordinator decision if ever required.
- **(b′) Designated proposer for validators only** (node-level
  self-gating) — degrades small bonded miners (a 1% miner's designated
  rounds come ~100 rounds apart, past the 30 s re-job, so its solutions
  would usually expire unproposed) while an outsider with no bond
  proposes freely.
- **(c) Lock persistence** — no lock ever forms (needs a polka first).
- **(d) Round synchronization** — `highest_round_seen`/`propose_round`
  already exist; sync alone does not change which block each node holds.
- **(e) Weakening the engine's per-round first-seen rule** — rejected
  outright (safety property).
- **(f′) Timeout jitter instead of proposal jitter** — only ~5% per
  round (window ~100 ms of a 2 s round) and slows uncontested round
  turnover; proposal jitter gives ~99% per-round convergence locally.

### Regression tests (release mode, ADR-095 discipline)

Four new tests; all were written FIRST and observed FAILING on
unmodified code, then PASSING with the fix:

| Test | Fail-without-fix | Pass-with-fix |
|---|---|---|
| `gossip_id_proposal_includes_round` (sicash-networking) | `left != right` — same `Proposal(Hash(...))` across rounds | pass |
| `same_block_reproposed_at_new_round_is_new` (sicash-node gossip) | "same block, new round: new — must reach the engine again" | pass |
| `pow_propose_delay_is_bounded_deterministic_and_seed_sensitive` | failed when the max const was temporarily set to 0 ms (modulo-by-zero panic in the draw) | pass |
| `pow_proposal_jitter_delays_own_proposal_within_round` (real node) | failed with the gate bypassed (`if true { // TEMP-NO-GATE`): "own block proposed inside the jitter delay" (panic at `node.rs:2929`) | pass |

One pre-existing test (`solved_unfinalized_job_is_reprepared_after_idle_grace`,
ADR-095) failed WITH the fix on the first full-suite run (86 passed, 1
failed in `sicash-node`): it asserted a proposal on the very first
`act()` tick after `force_round_end()`, and the jitter legitimately holds
a proposal for up to 1 s into a round. Updated to poll `act()` until the
round-1 proposal appears (deadline-guarded, same pattern as the test's
other steps). The test's intent is unchanged: the fresh block is proposed
at round 1, the stale round-0 block never again.

### Testnet reproduction (script `vote-split-testnet.sh`)

2 nodes, stakes 2425/2335 (total 4760, quorum 3174), S=100,000 / H=43,200,
epoch 1440, halving 730, test chain id `0x5349434153480020`, both mining,
separate local datadirs, local ports. 2400 s each. Heights sampled every
10 s; a "stall" is > 60 s with no finalized height.

| Run | Binary | Final height | Stalls > 60 s | Longest stall | `own proposal rejected` | `rejected proposal from peer` | Stale-job retirements |
|---|---|---|---|---|---|---|---|
| old | unmodified HEAD `4606762` | 42 | 10 | 606 s (height 1) | 41 | 134 | 77 + 77 |
| fixed | (a) only | 2 (stopped early ~430 s) | 1 | 413 s (height 2) | 2 | 76 | 13 + 13 |
| fixed2 | (a)+(f) | **262** | 8 | 132 s | 44 | 16 | **0 + 0** |

Notes, stated honestly:

- **The unmodified-code reproduction did NOT wedge permanently.** On HEAD
  (includes the ADR-095 30 s re-job) a split cannot wedge forever as on
  live — the live binary predates ADR-095, so no fresh hashes ever
  arrive there. What the control run shows is the same disease in its
  transient form: 10 stalls of 1–10 minutes per height in the
  instant-solve regime, 77 stale-job retirements per node, height 42
  after 40 minutes.
- **(a) alone showed no measurable improvement** in the instant-solve
  regime: height 2 after ~7 min, one 413 s stall, re-proposals reaching
  the peer engine every round but all rejected as `DuplicateProposal`.
  The run was stopped early by the worker once that verdict was clear;
  its partial data is kept under `~/workspace/sicash-vote-split-runs/fixed/`.
- **(a)+(f) finalized steadily past the stall heights:** height 262 in
  2400 s (6.2× the control), 0 stale-job retirements (no height ever
  waited 30 s post-solve without finalizing), 8 peer-proposal rejections
  per node across the whole run (the race is almost always won cleanly
  in the first round). Its 8 stalls > 60 s all sit at heights ≥ 220,
  where DAA has raised k to ~11–12 and solving itself takes minutes —
  solve-bound, not a consensus wedge (pace was ~1 block/s early,
  ~5.5 s/block by height ~170, ~15 s/block by height ~220,
  ~30–60 s/block past height 240). Both nodes agreed on height 262 and
  the state root at run end; same for the old run at height 42 (no fork
  in any run).
- The first old-code and (a)-only runs were lost to a VM cell replacement
  (~05:44 UTC) that wiped `/tmp` and killed the nodes; only partial
  observations survived (old: height 9 at ~306 s). Work was moved to
  persistent `~/workspace/sicash-vote-split-runs/` (saved binaries:
  `bin/sicash-node-old`, `bin/sicash-node-fixed`, `bin/sicash-node-fixed2`).
- The old run's `SUMMARY.md` was regenerated manually from its
  `heights.csv` + node logs with the script's own summary logic: the
  script exited 2 without writing it, because the script file was edited
  mid-run and bash re-read a shifted line (`line 162` syntax error).
  Lesson recorded: never edit a running script. The fixed2 run used the
  final script unedited and completed with exit 0 and its own SUMMARY.

### Full test suite (release)

`cargo test --workspace --release`: **585 passed, 0 failed, 1 ignored
(586 total)** — baseline 582 (581 passed + 1 ignored) + 4 new tests.
Per-crate: bridge 28, core 263, economics 25, mempool 15, modules 20,
networking 25, node 87, pow 11 (+1 ignored), consensus 97, integration
(bond_end_to_end 1, bond_single_node 1, module_worker_end_to_end 2,
supply_reconcile 9, unix_socket_rpc 1), doc-tests 0.

Caveat: the totals come from two runs, not one invocation. The first
full run (`-j 2`, `--no-fail-fast`) passed every target except
`sicash-consensus --lib`, whose test binary was SIGKILLed by the VM's
OOM killer — twice, in two separate attempts. That is environmental,
not a test failure: the consensus crate is untouched by this change,
and the same binary passed in the first full run of the day. The
consensus lib was then run separately with `--test-threads=1` (serialized
sim tests): **97 passed, 0 failed** in 422 s. The OOM is the VM's ~6 GB
cell limit plus the live Part D node (~540 MB) plus parallel sim tests
that allocate heavily.

### Breaking-change verdict

**NOT wire-breaking and NOT consensus-breaking.** The `Proposal` wire
format is unchanged (it already carries `round`); `GossipId` is a local
seen-set key, never serialized; engine acceptance rules untouched;
proposal delay is local timing. BUT liveness requires **ALL validators
on the fix** — an old node still dedups by hash alone and proposes with
no delay. The live chain runs the pre-ADR-095 binary anyway and needs a
fresh launch (new chain id) regardless — the fix lands with that launch,
never by upgrade.

Costs: one seen-set entry per (block, round) instead of per block
(50,000-entry clear still ~28 h of stalling); proposal delay adds on
average 500 ms before a node's own PoW proposal per round (bounded
1 s, below the 2 s round timeout). No new config, RPC, or state change.
