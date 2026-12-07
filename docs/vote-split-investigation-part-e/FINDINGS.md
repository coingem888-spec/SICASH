# Part E live-wedge investigation — FINDINGS

> Investigation coordinator report. Boss chose this (option B, same pattern as
> the Part D investigation): investigate the LIVE vote-split wedge before any
> relaunch. The watchdog cron was PAUSED for the whole investigation, so no
> restarts disturbed the evidence.
>
> Repo HEAD: `b90def7` (ADR-106 `ec84fa7` + findings `cb745b3` + chain-id
> `cbc0b98` + wedge addenda `f9398a7`/`b90def7`). Work in this directory is
> committed by the coordinator after independent verification (see §7).
>
> Live chain: Part E, id `6001401926297059333` (suffix `0x05`), binary
> `cbc0b98`, SHA256
> `c9f59364cfa8ae859352eb9dc0b83829b9265b7c637e7ab53dad7f8274fa9d1f`.
> Launched 2026-12-02 ~16:51 +07. Wedged at height 190 since 09:51 UTC
> (16:51 +07); last finalized block 189.

## 0. Verdict

**The ADR-106 fix does not hold live — and the reason is now measured, not
inferred.** The fix's timing model is falsified on two premises at once:
33–37% of proposals bypass the [0,1000 ms) delay entirely (mid-round
solves propose immediately), and 24–37% of received votes are discarded as
`WrongRound`, with rounds ending polka=none 86% of the time. The wedge is a
**stochastic tail event of a common split process, not a latency
threshold**: it reproduced once at 300 ms injected latency (height 148,
1,825 s) and never at 500 ms, never in 3 repeat 300 ms runs, never in
560 control heights. Splits happen on ~20% of heights even at ~1 ms
latency — ~100× the model's prediction.

**The chosen fix is ADR-107 — a cross-round valid-value tie-break
(min-hash winner, loser stands down).** It is deterministic where ADR-106
was probabilistic: after a split round with no polka, both nodes agree on
the minimum block hash and the loser does not propose its own block in
following rounds, so the next round has exactly one proposer. Verified:
**538 fix heights at L300, 0 wedges**, split rate cut ~3–4× vs control
(0.32 vs 1.03 rejections/height), 114 successful freezes, 0 voids.
**Honest limit, stated plainly:** the control did not wedge in its 560
heights either, so there is no direct A/B wedge-rate comparison — the fix
removes the mechanism that sustained the wedge; it has not been observed
breaking a wedge, because no wedge occurred while it ran. The wedge-regime
vote fate is still unobserved (no wedged vote-logging run exists).

**Both live binaries were verified by SHA to be the ADR-106 build** — the
live failure is NOT a wrong-binary deploy. The fix genuinely fails live.

## 1. Live state and evidence preserved

Evidence snapshot: `docs/vote-split-investigation-part-e/evidence/`
(captured 2026-12-02 10:38–10:40 UTC / 17:38–17:40 +07, read-only, no node
touched). Contents with SHA256 in `evidence/README.md`:

| File | Size | Notes |
|---|---|---|
| `vm-chain.log` | 89,862 B | VM datadir copy; binary chain data |
| `bootstrap-chain.log` | 88,616 B | Host datadir via scp; mtime 09:51 — untouched since the wedge |
| `bootstrap-journal-wedge.txt` | 62,606 B | `journalctl -u sicash-node --since 09:40`; covers the whole life of the Part E bootstrap process (service start 09:42:21, pid 58068) |
| `vm-node.log` | 1,529 B | `/tmp/vm-join-parte.log`, copied first (12 lines — current process only) |
| `health-vm.txt`, `health-bootstrap.txt`, `status-vm.txt`, `status-bootstrap.txt` | — | Both nodes at capture |

**State at capture:** both nodes height 190, state_root
`7ab1b02b55f02083cc790dbe010072693e5c0d9802092b9f03dfafe0e624a16d`,
peers 1, bonded 2,050, PoW mode (190/43,200; 2,050/100,000),
`healthy: false`. **No fork.** Bootstrap gap 2,891 s (~48 min).

**Rejection counts (wedge window 09:40–10:39 UTC): bootstrap journal 52
`own proposal rejected` lines, 33 distinct proposal hashes, 0 MTP
rejections. VM log: 5 lines, 3 distinct hashes — none of the 3 appears in
the bootstrap journal, i.e. each side rejects the other's proposals.**
22 stale-job retirements and 14 dial failures in the bootstrap journal
window; 2 retirements, 0 dial failures in the VM log.

**State at the end of the investigation (2026-12-02 16:44 UTC, read-only
check):** the VM node is DOWN — no process, no listeners on
19333/19443/9334/9444, `/tmp/vm-join-parte.log` gone. That is a VM cell
replacement (wipes `/tmp`, kills processes), not a node crash: the
watchdog was paused, so nothing restarted it. The bootstrap is still
`active` (same pid 58068 since 09:42:21 UTC), still mining at height 190
(retiring stale solved job 698 at 16:44:26 UTC) and dialing 127.0.0.1:9334
every ~6 s (connection refused). Host `chain.log` mtime is still 09:51.
The Part E chain is therefore now fully halted, not just wedged — but the
evidence was already captured, and the halt changes nothing about the
investigation conclusions. (The Part F launch rebuilds tunnels + VM node
from scratch, so this state does not block the launch plan in §6.)

Terminology note (from the evidence worker): `status` reports
`"finalized": 190` while the brief says "last finalized 189" — both are
right: 190 blocks 0–189 are finalized; the next block to build is 190.

## 2. Root cause — the ADR-106 model, falsified by measurement

Full analysis: `code-analysis.md` (520 lines). Full reproduction:
`latency-reproduction.md` (426 lines). Harness + run artifacts:
`~/workspace/sicash-latency-runs/` (control, L50/L100/L200/L300/L500,
vote-logging runs; userspace TCP delay proxy — `tc netem` is unavailable
on this VM, no `CAP_NET_ADMIN`; proxy verified to carry 100% of
consensus traffic and to deliver median delay within 1–9 ms of
configured L).

### 2.1 The model and what it predicted

ADR-106's fix: gossip identity (block hash, round) + randomized PoW
proposal delay uniform [0,1000 ms) per (height, round), drawn from a
per-process seed. A round converges iff the earlier proposal reaches the
peer before the peer's delay expires, i.e. |d_A − d_B| > one-way latency
L, giving P(split/round) = 2L/1000 − (L/1000)² — 0.2% locally (L≈1 ms),
51% at L=300 ms, 100% at L ≥ 1000 ms. Expected rounds to converge =
1/(1−p): even at L=500 ms, ~4 rounds (~8 s).

### 2.2 Both premises fail live (measured)

**Premise 1 — "both solutions are pending at round start, so the delay
orders them" — FALSE.** The delay gates only the node's own PoW proposal
when a solution is already pending at round start; a solution arriving
mid-round proposes immediately (gate already satisfied). Measured: the
gate applied to only **63–67% of proposes — 33–37% bypass the delay
entirely**. Peer proposals arrive median ~735 ms into the round; paired
race margins median +147/+240/+360 ms, peer-first 64–69%. At height 190
with ~second-scale solves, the mid-round case is the normal live case.

**Premise 2 — "votes then decide the round" — FALSE in a quarter to a
third of cases.** **24–37% of received votes are discarded as
`WrongRound`** (mostly late nil-precommits; prevote WrongRound 4–23% per
run, gaps almost all exactly 1 round late). Rounds end with polka=none
**86% of the time**; heights take median 4–5 rounds (max 44). Rounds are
local 2 s timers with no cross-node sync, and votes require an exact
round match — so round offsets silently discard votes even though
proposal receipt re-syncs rounds.

**Consequence — the model does not predict the live chain at all.** Even
at ~1 ms latency, ~20% of heights split — ~100× the model's prediction.
The model's ~2-round convergence at L=300 ms is falsified: the
reproduction wedge lasted 400+ rounds with no convergence.

### 2.3 The wedge is a stochastic tail event, not a latency threshold

Latency sweep (2 nodes 1,230/820, quorum 1,367, both mining, target 200
heights, 2,400 s budget per run):

| Run | Wall | Heights | Stalls >60 s | Rej/height | Retirements |
|---|---|---|---|---|---|
| control 1 ms | 1,031 s | 200 | 0 | 0.196 | 0 |
| L50 | 707 s | 200 | 1 (65 s @197, solve-bound) | 0.261 | 0 |
| L100 | 657 s | 200 | 0 | 0.387 | 0 |
| L200 | 782 s | 200 | 0 | 0.648 | 0 |
| **L300** | **2,402 s (budget)** | **147 finalized** | **1 — WEDGE @148, 1,825 s** | **1.293** | **32** |
| L500 | 1,112 s | 200 | 0 | 1.698 | 2 |

Split rate rises monotonically with L; wedging does not: L500 never
wedged, and 3 repeat runs at 300 ms never wedged (wedge incidence 1 in 4
runs, ~1 in 700 heights). The L300 wedge: 558 unresolved rejections at
18.3/min, 32 stale-job retirements, none finalized. No phase-lock in
retirements (L300: only 3/32 paired within 60 s; counts differ 19 vs 13)
— cycle *starts* are synchronized within ~L, but independent solve times
desynchronize proposes.

### 2.4 The §0 puzzle — lost races, resolved in the converging regime

The Part D analysis left a sharp puzzle: ~31 lost proposal races should
each have finalized the peer's block within a round (the loser then
prevotes it), yet none did. The vote-logging runs answer it for the
**converging** regime: lost races DO finalize via polka (101–115 of
~183–203 rejected races show a polka in the race→finalize window; only
0–1 WrongRound discards inside resolving windows). The wedge regime is
different — and **its vote fate is still unobserved**: three wedged
vote-logging attempts never wedged. The evidence points at round-phase
offset locking into a bad attractor (leader/lagger roles flip between
runs), with both WrongRound loss and bypass re-splits live at L300. This
gap is stated here, not papered over.

### 2.5 Not a wrong-binary deploy

Step 0 of the vote-logging work verified both live binaries by SHA
(read-only, before coding): VM durable copy and host
`/home/ubuntu/sicash-node` both equal
`c9f59364cfa8ae859352eb9dc0b83829b9265b7c637e7ab53dad7f8274fa9d1f`
(the ADR-106 build; host file dated Dec 2 09:41). Repo code tree is
exactly the ADR-106 + chain-id tree (`git diff cbc0b98 HEAD -- '*.rs'`
empty; the two commits on top are doc-only). The fix genuinely fails
live.

## 3. Vote logging — the honest gap, closed for future runs

Implemented (uncommitted in the tree at the time of writing; committed
with this investigation — see §7): all 7 log lines of `code-analysis.md`
§4 (L1–L7), via `eprintln!` matching the existing node-side style:

```
vote cast=prevote height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 locked=false
vote cast=precommit height=190 round=42 voter=abcd..12 choice=hash:9f3c..77e1 lock_set=true finalized=false
vote timeout=precommit height=190 round=42 voter=abcd..12 choice=nil
vote recv=prevote height=190 round=42 voter=ef01..34 choice=hash:9f3c..77e1 outcome=accepted tally=2050/1367
vote recv=prevote height=190 round=42 voter=ef01..34 choice=hash:1a2b..90cd outcome=rejected reason=WrongRound expected=43 got=42
propose race height=190 round=42 delay_ms=637 round_elapsed_ms=641 held_peer=false outcome=accepted
proposal recv height=190 round=42 proposer=ef01..34 outcome=accepted round_elapsed_ms=812 own_proposed=false
round end height=190 round=42 prevote_tally={9f3c..77e1:1230, 1a2b..90cd:820, nil:0} polka=none
```

Sites: `take_prevote` (engine.rs:1054), `take_precommit` (1199), both
timeout votes (1109, 1254), `on_vote` (1275 — now a thin wrapper over the
untouched `on_vote_inner`, so every return point is covered including
`AlreadyFinalized`), `act()` race logging (node.rs:1417–1448),
`handle_inbound` proposal arm (node.rs:1897–1930). New data-only public
accessors on `Engine`: `has_proposal()`, `prevote_tally(round)`,
`prevote_polka(round)`. Truncation per §4: hash first 4 + last 4 hex,
voter first 4 + last 2. **No consensus rules, vote counting, timing, or
chain parameters changed — logging only** (+622/−1 lines: engine.rs +373,
node.rs +250/−1; 8 new tests; full suite 594 passed / 0 failed / 1
ignored at that point, independently verified by the coordinator running
the 8 new tests).

Two minor deviations from §4, with reasons (from the implementer):
L5 `round=` is the propose round (`propose_round()`), which can exceed
the engine round on a lagging node; the delay key is the engine round.
L7's snapshot is taken after the timeout votes in `force_round_end`, so
the tally includes the node's own timeout prevote.

## 4. The fix — ADR-107 cross-round valid-value tie-break

ADR-107 (`DECISIONS.md:6623`): **after a round ends with no prevote
quorum (polka) and ≥2 distinct VALID block hashes were in play, both
nodes agree on the minimum block hash as winner; the loser stands down
(does not propose its own block in following rounds), so the next round
has exactly one proposer.** PoW only. No chain parameters changed.
ROUND_TIMEOUT unchanged (2 s).

Safety details (why this cannot be gamed into a freeze): a candidate hash
is recorded only if it is the node's own block, was engine-accepted, or
was `DuplicateProposal`-rejected AND passes the new read-only
`Engine::check_proposal_valid` (same checks as `on_proposal`, no
mutation) — this closes the garbage-hash freeze attack. Freeze persists
until finalization; voided only on an empty stand-down round; re-freezes
from the live set. Not wire-breaking / not consensus-breaking, but
liveness needs ALL validators on the fix → **fresh launch only, never
upgrade**. Known limit (in the ADR): a lagging node learns the freeze
one round late; both nodes stayed in lockstep in all runs, so this was
not isolated.

Implementation: NEW `crates/sicash-node/src/tiebreak.rs` (354 lines, pure
`TieBreak` state machine + 5 unit tests); `node.rs` wiring (field + init;
`act()` stand-down check after the jitter gate, before `propose_block`,
job/solution kept; `handle_inbound` candidate recording;
`force_round_end` freeze/refreeze/void evaluation; clear on height
advance; run-loop prune) + 1 node integration test; `engine.rs`
`check_proposal_valid` + 1 test; `main.rs` +1 line (`mod tiebreak;`).
Neuter check passed: forcing `stands_down` false makes the node test
FAIL (panic at the round-1 "loser must not propose" assertion); restored
after. 7 new tests total.

### 4.1 Verification — fix vs control at L300 (full tables in `mechanism-verification.md`)

| Run | Wall | Heights | Stalls >60 s | Wedges | Rej/height | Freezes | Voids |
|---|---|---|---|---|---|---|---|
| Fix run 1 | 3,633 s | 288 (0–287) | 11 (longest 176 s) | 0 | 0.244 | 63 | 0 |
| Fix run 2 | 2,312 s | 250 (0–249) | 9 (longest 127 s) | 0 | 0.414 | 51 | 0 |
| **Fix total** | | **538** | **20** | **0** | **0.32** | **114** | **0** |
| Control s1 | 952 s | 200 | 0 | 0 | 1.025 | — | — |
| Control s2-partial | 545 s | 160 | 0 | 0 | 1.14 | — | — |
| Control s3 | 887 s | 200 | 0 | 0 | 0.955 | — | — |
| **Control total** | | **560** | **0** | **0** | **1.03** | — | — |

All 20 fix stalls were verified solve-bound (0 rejections/freezes/
stand-downs in every stall window; longest checked in full: 102.6 s with
first proposal at +101 s, finalized ~1.5 s later). **0 stale-job
retirements in fix runs** (vs 32 in the sweep L300 run that wedged). All
114 freezes fell in heights 0–155 — splits stop forming once DAA solve
times exceed round times, which is also why the wedge lives in the
low-height regime (reproduction wedge at height 148; live Part E wedge at
height 190). Rejection→finalization latency in all runs: median
0.22–0.30 s, p90 0.39–0.44 s, max 0.55 s — every split that formed
resolved within one round; the difference is re-split frequency, not
resolution speed.

**What this does NOT prove.** The control did not wedge in these runs
(0/560 heights; 0/3 is expected with probability 0.75³ ≈ 0.42 against
the ~1-in-4-runs baseline), so there is no direct A/B wedge-rate
comparison: the wedge is a ~1-in-700-heights tail event and neither side
sampled it. The claim rests on (a) the deterministic argument — with a
frozen min-hash winner and the loser standing down, the next round has
exactly one proposer, so the re-split attractor that sustained the
1,825 s wedge cannot recur — plus (b) the measured ~3–4× split-rate
reduction and 114 successful freezes, plus (c) the unit + neuter tests.
The fix removes the mechanism that sustained the wedge; it has not been
observed breaking a wedge, because no wedge occurred while it ran.

**Deviations from the plan, stated plainly.** Single-run 500-height fix
target NOT met (longest single fix run: 288 heights). The DAA ramp makes
it infeasible in reasonable time: pace degrades 3 s/height (0–150) →
8.6 s (150–200) → 21.6 s (200–250) → ~43 s/height by ~260, toward the
60 s ASERT target; one run to 500 needs ~4–5 h. Exposure is 538 heights
across two independent seeds instead; the wedge-relevant split-heavy
regime (heights < ~200) is fully covered twice. Fix L500 run not done
(time; L500 never wedged in the reproduction either). Void path never
fired live (0 voids in 538 heights) — unit-test coverage only.

## 5. Rejected alternatives

| Alternative | Why rejected |
|---|---|
| Jitter-gate repair + widen window (W=3000 ms, 5 s rounds) | Stays probabilistic; the L300 wedge lasted 400+ rounds, far beyond any jitter-only failure; also slows uncontested finalization to ~5 s/block. |
| Designated proposer per round | Outsider chicken-and-egg vs undecided ADR-064 auto-bonding; degrades small miners; a down designated proposer stalls every round until fallback. |
| Lock/polka-based round skipping | Cannot fire — no polka forms in a split, so no lock ever exists. |
| Vote re-broadcast on round timeout | Treats a symptom (lost votes), not the split; remains a possible cheap follow-up. |
| Latency-adaptive window | Still probabilistic with the same unbounded worst case. |

## 6. Fresh-launch plan — Part F (suffix 0x06), for Boss's approval

**No launch happens on this plan alone — Boss's explicit approval is
required, as for Parts D and E.**

- **Chain id `6001401926297059334`** (suffix `0x06`,
  `0x5349434153480006`, constant `PUBLIC_TESTNET_CHAIN_ID_5` in
  `crates/sicash-core/src/types.rs` + pinning test, mirroring the Part D/E
  pattern). Part E (`...9333`) is abandoned at height 190; no state,
  token, or validator carries over.
- **Binary:** HEAD after this investigation (vote logging + ADR-107) +
  1 chain-id-constant commit on top (local only). Record SHA256; verify
  `cargo test --workspace --release` green before deploying (consensus
  lib serialized `--test-threads=1` if OOM-killed).
- **Genesis params UNCHANGED:** epoch 1,440, pool 14,384/day, halving
  730, burn 500/solution, H=43,200 / S=100,000, min bond 1,000, cap 100.
  Same genesis script (`scripts/make-public-genesis.sh`) + genesis check
  as Parts D/E.
- **Host 147.5.119.52:** archive Part E chain.log + genesis FIRST
  (`/home/ubuntu/sicash-parte-archive/`, per the Part C/D pattern), then
  wipe datadir + redeploy. Remember the Part D deploy fix: `init` writes
  `listen_addr 127.0.0.1:9333` — sed to `0.0.0.0:9333` before (re)start.
  **Bootstrap starts WITHOUT `--agent`** (Part D agent.log spam defect).
- **Sequence (per the Part D/E pattern):** bootstrap mines + finalizes
  alone first (verify: height advancing, `healthy: true`, bonded math
  `100 + 5×height`); then VM node joins via tunnels 19333/19443
  (keepalives REQUIRED), faucet 1,000,000, VM bond 1,000; verify both
  nodes healthy, same height/root; then hand over to the watchdog.
  **Note:** the VM node is currently DOWN (cell replacement, §1) and the
  watchdog is PAUSED — the launch rebuilds tunnels + VM node from
  scratch, so no separate restore is needed first.
- **Watchdog MUST be updated at launch:** body currently pins the Part E
  binary + SHA256 `c9f59364…` and is DISABLED. Repoint to the Part F
  binary + new SHA256 and chain `...9334`, reset
  `watchdog-state.txt`, re-enable only after the launch verifies —
  otherwise it will restore the wrong binary. Keep the stall signal on
  the bootstrap's `seconds_since_last_block` (fixed at the Part E
  launch).
- **Launch record** per the Part D/E pattern
  (`docs/testnet/genesis-launch-2026-12-02-partf.txt`) with the full
  restore runbook for the Part F binary + commit local only.
- Q-22, unbonding terms, and every other open item are NOT decided by
  this launch.

## 7. Coordinator verification and commits

Independently verified by the investigation coordinator (not just the
workers):

- **Evidence:** all 9 files present in `evidence/` with the hashes in
  `evidence/README.md`; rejection counts re-checked against the brief
  (bootstrap 52/33 distinct, VM 5/3, 0 MTP).
- **Code analysis:** `code-analysis.md` (520 lines) on disk; its timing
  model and §0 puzzle are the basis of §2 above.
- **Vote logging:** diff matches the report exactly (engine.rs +373,
  node.rs +250/−1); all 8 new tests pass by direct run
  (consensus vote-filtered 19 passed incl. the 5 new engine tests; node
  vote-filtered 7 passed incl. the 3 new node tests). Step-0 SHAs
  (both live binaries = `c9f59364…`) are worker-verified.
- **Latency reproduction:** `latency-reproduction.md` (426 lines) on
  disk; run artifacts under `~/workspace/sicash-latency-runs/` (control,
  L50/L100/L200/L300/L500, vote-logging runs, proxy script, per-run logs).
- **Mechanism:** all 7 new tests pass by direct run (6 node tiebreak
  tests + 1 engine `check_proposal_valid` test); the 8 removed lines in
  `node.rs` are the intended restructuring (import expansion + the
  propose-path change that keeps job/solution when standing down);
  `engine.rs` has 0 deletions. `mechanism-verification.md` (218 lines)
  read in full; its fix/control tables are reproduced in §4.1.
- **Full suite, coordinator's own run:** `cargo test --workspace
  --release -j 2 --no-fail-fast` → **601 passed, 0 failed, 1 ignored**
  (bridge 28, consensus 103, core 264, economics 25, mempool 15,
  modules 20, networking 25, node 96, pow 11 + 1 ignored, integration
  14; CARGO_EXIT=0). Baseline 585 (ADR-106) + 1 pinning test + 8 logging
  tests + 7 mechanism tests = 601. The suite number is therefore
  independently confirmed, not worker-reported.

**Commits (local only, no remote, no push):**

- `c27c185` — Part E investigation: vote-level logging (L1–L7) +
  ADR-107 cross-round tie-break (5 files, +1,398/−8).
- Docs commit — this directory (evidence, code-analysis,
  latency-reproduction, mechanism-verification, FINDINGS.md),
  committed immediately after the code commit (see `git log`).

**Live chain untouched by this investigation:** no restarts, no redeploy,
no binary swap, no state/stake changes; host access was read-only
(journal/scp/sha reads). The watchdog cron remains PAUSED (Boss's
decision at the start of this investigation) and must be repointed to
the Part F binary + SHA and re-enabled only at the Part F launch (§6).
No launch was performed. Q-22, unbonding terms, and chain parameters
were not decided or changed.
