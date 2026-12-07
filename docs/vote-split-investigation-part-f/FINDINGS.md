# Part F live-wedge investigation — FINDINGS

> Investigation coordinator report. The Part F chain wedged at height
> 380 on 2026-12-03 ~12:32 +07; the watchdog restarted the VM node
> three times (12:46, ~12:53, 13:02) and all three restarts failed.
> The parent reported the wedge to Boss at ~12:52 with two options
> ("investigate now + pause watchdog" / "pause watchdog, decide
> later"). Boss did not answer within 15+ minutes, so the parent
> proceeded under his standing 5-minute rule ("5p không thấy tôi trả
> lời thì chọn phương án tối ưu, đừng đợi nhé", 2026-11-29): the
> watchdog was PAUSED (~13:09 +07 — pausing is common to both offered
> options, and stops the restart loop from destroying vote-log
> evidence, since every restart truncates `/tmp/vm-join-partf.log`),
> and this investigation was spawned (~13:11 +07), following the Part
> E precedent (Boss chose investigate + pause there). The watchdog
> stayed paused for the whole investigation, so no restarts disturbed
> the evidence.
>
> Repo HEAD: `4b4677d` (Part F launch record; ADR-107 binary commit
> `0b4d24e`). Work in this directory is committed by the coordinator
> after independent verification (see §8).
>
> Live chain: Part F, id `6001401926297059334` (suffix `0x06`),
> binary `0b4d24e`, SHA256
> `d84d133c653b6943c87721872d56c085629c3ea64877089934ee412df17eb13e`.
> Launched 2026-12-03 ~10:44 +07. Wedged at height 380 since ~12:32
> +07; last finalized block 379.

## 0. Verdict

**ADR-107 does not hold live — and the reason is now measured, with
the wedge-regime vote fate observed for the first time.** The live
split is **not** the proposal-vs-proposal split ADR-107 models. It is
a **proposal-vs-LOCK split**: the bootstrap locked on block
`3b98..f171` at round 233 — the wedge's only prevote polka — then
precommitted it once and has prevoted it 1,072× since, while proposing
a rotating series of new blocks. The VM adopts the bootstrap's
proposals and prevotes them, yet every round still splits
`{3b98:1365, other:1635}` against quorum 2,001, because the
bootstrap's vote is pinned to a hash it no longer proposes and no
longer possesses (`LockedValue` stores hash + round only). The
tie-break only manipulates proposals, never votes or the lock, so even
perfect tie-break rounds change nothing: rounds 1225–1226 are exactly
the clean single-proposer rounds ADR-107 promises, loser prevoting the
winner, tally still split. The tie-break engaged and voided **six**
times (5 bootstrap cycles + 1 VM cycle) and produced **zero** polkas.
From round 234 on, the wedge is a structural deadlock, not a race:
`3b98` can reach at most 1,365, any other block at most 1,635, quorum
is 2,001.

**The chosen fix is ADR-108 — the locked node re-proposes its locked
value** (Tendermint's standard locked-proposer rule, never implemented
for PoW mode), **plus two complements**: void only after K=3
consecutive stand-down rounds the winner missed, and the loser
prevotes the frozen winner from memory. It is deterministic where
ADR-107 was proposal-only: the locked value becomes a live proposal
again, the tie-break freezes on it, both nodes prevote it, and the
height finalizes. Verified: **610 passed / 0 failed / 1 ignored**
full suite (coordinator's own runs); **two independent constructed
wedges finalized on the locked block** with the fixed binary (6.0 s
and 88.1 s after the lift) while the live binary stayed wedged 150 s
past the lift on the same construction. **Honest limits, stated
plainly:** convergence time is unbounded to a few rounds (it depends
on the locked hash's rank and on round phase — 6 s vs 88 s observed);
the prevention runs prove no-regression, not prevention (0 wedges is
already the local control result); the lock is in-memory only, so a
restart clears it — noted as an observation, not a fix (see §7).

**Both live binaries were verified by SHA to be the ADR-107 build**
— the live failure is NOT a wrong-binary deploy. The fix genuinely
fails live, for a reason ADR-107 did not model.

## 1. Live state and evidence preserved

Evidence snapshot: `docs/vote-split-investigation-part-f/evidence/`
(captured 2026-12-03 13:13–13:14 +07, read-only, no node touched;
plus the parent's pre-investigation copies). Contents with SHA256 in
`evidence/README.md`:

| File | Size | Notes |
|---|---|---|
| `bootstrap-chain.log` | 196,078 B | Host datadir via scp |
| `bootstrap-journal.txt` | 3,872,383 B / 27,705 lines | `journalctl -u sicash-node --since "2026-12-03 03:00"`; whole chain life (service start 03:08:50 UTC) |
| `vm-chain.log` | 196,434 B | VM datadir copy |
| `vm-node-2026-12-03-1311-baseline.log` | 157,737 B / 1,663 lines | `/tmp/vm-join-partf.log`, copied 13:13 (first action) |
| `vm-node-2026-12-03-1306-post-restart3.log` | 87,274 B / 926 lines | Parent's copy ~13:06 |
| `vm-node-2026-12-03-1258-post-restart2.log` | 63,913 B / 681 lines | Parent's copy ~12:58 |
| `vm-node-2026-12-03-1252.log` | 25,721 B / 272 lines | Parent's copy ~12:52 — POST-restart log (rounds 0–824, 0 tie-break lines); see provenance note below |
| `health-vm.txt`, `health-bootstrap.txt`, `status-vm.txt`, `status-bootstrap.txt` | — | Both nodes at capture |
| `ANALYSIS-vote-logs.md` | 16,021 B | Worker A quantitative analysis (all counts exact parses, re-verified by grep) |

**State at capture (13:14:11 +07):** both nodes height 380,
state_root
`f0f50810d89916fc5477be92d17d4369210c8180217590df9fbb18d86a41e61b`,
peers 1, bonded 3,000, PoW mode (380/43,200; 3,000/100,000),
`healthy: false`. **No fork.** Bootstrap gap 2,465 s (last block
~12:33:06 +07). Binary SHA verified `d84d133c…` on the live copies.

**Provenance correction — the 718 sequence.** The parent's brief
cited rounds 718–719 with `tiebreak standdown … winner=336b..76eb
own=e16b..8dc1` and a later hash `8067..44c3`. The string `336b`
appears NOWHERE in any preserved file (all 4 VM logs + the bootstrap
journal, verified by grep). What happened: the parent read those lines
from the live tail of `/tmp/vm-join-partf.log` at ~12:52, and the
watchdog restarted the VM node between that read and the copy — the
restart truncates the log with `>`, so the pre-restart process's log
(rounds 718–728, with the standdown/void lines) was destroyed before
preservation; the `1252.log` file is the post-restart log. The
observation was real (the bootstrap journal independently shows the
VM prevoting `e16b..8dc1` at 05:52:37–39 UTC, the same minute), but
it is unpreserved and is cited here only as a lost live observation,
never as preserved evidence. The mechanism it showed
(standdown → void → re-propose own block) IS corroborated in
preserved evidence: the 1311-baseline sequence (freeze 1219, void
1227) and five bootstrap freeze/void cycles (§3). The pre-existing
evidence README's claim that the 718 lines are "in this copy" (the
1252 log) was false and has been corrected.

**Two more corrections to the starting facts.** (1) The "13:01
watchdog" `5a42..f5eb` sighting is ~4 minutes early: the VM voted
`5a42` in run-3 rounds 1066–1079, timestamped 13:04:50–13:05:18 +07
(14 round ends `{3b98:1365, 5a42:1635}`, polka=none — tallies and
quorum confirmed exactly). At 13:01 the VM was in run 2 (voting
`42ff`/`36df`/`97c4`/`dd90`) and the bootstrap was between tie-break
cycles (void 948 at 13:00:41, next freeze 1025 at 13:03:23), having
already frozen/voided 3 times. "Tie-break not triggering" was a
snapshot artifact. (2) Quorum at height 380 is **2,001**, not 2,000:
`quorum_threshold(total) = floor(2·total/3) + 1`
(`lib.rs:162–166`); every live tally line says `1365/2001`.

**State at the end of the investigation (~15:35 +07, read-only
check):** the VM node is DOWN — no process, no listeners on
19333/19443/9334/9444, `/tmp/vm-join-partf.log` gone. That is a VM
cell replacement (VM uptime 55 min at 08:34 UTC, so the cell started
~14:40 +07; `/tmp` wiped, home intact, datadir intact), not a node
crash: the watchdog was paused, so nothing restarted it. The
bootstrap is still alive (same process since 03:08:50 UTC, uptime
19,597 s at the final check, peers 0, gap 10,940 s, `healthy:
false`), still at height 380 with the same root. The Part F chain is
therefore now fully halted, not just wedged — but the evidence was
already captured, and the halt changes nothing about the
investigation conclusions. (The Part G launch rebuilds tunnels + VM
node from scratch, so this state does not block the launch plan in
§7.)

Terminology note (from the Part E investigation, still true):
`status` reports `"finalized": 380` while this report says "last
finalized 379" — both are right: 380 blocks 0–379 are finalized; the
next block to build is 380.

## 2. Root cause — a proposal-vs-LOCK split (measured)

Full analysis: `code-analysis.md` (906 lines). Full vote accounting:
`evidence/ANALYSIS-vote-logs.md`. Reproduction baseline:
`~/workspace/sicash-latency-runs/partf-repro/` (worker C).

### 2.1 Wedge origin: round 233, the only polka in the wedge

- **Rounds 9–35 (05:33:28–05:34:25 UTC):** both nodes vote nil every
  round, tally `{nil:3000}`, polka=nil, 27 consecutive rounds. Neither
  node had a proposal yet (both mining).
- The VM prevoted `3b98..f171` in 13 rounds accepted by the bootstrap
  (119, 184, 223–233). Only one bootstrap prevote cast before round
  233 (`b6b1..e0f7` at round 108, locked=false).
- **Round 233 (05:36:22–24 UTC): the wedge's only prevote polka.**
  Tally `{3b98..f171:3000, nil:0}`, polka=hash `3b98..f171`. The
  bootstrap cast prevote `3b98` locked=false, then precommit `3b98`
  (lock_set=true, finalized=false) — its only hash-precommit in the
  wedge — and LOCKED on `3b98`. The VM's precommit for 233 was nil
  (accepted by the bootstrap at 05:36:22, tally 1635/2001). No
  precommit polka → no finalization. Journal ordering proves the VM
  could not have seen the polka: its precommit-nil arrived at the
  bootstrap BEFORE the bootstrap cast its own round-233 prevote. The
  `3b98` proposal had arrived at the VM at round_elapsed_ms=3468
  (3.5 s into the round); the VM's precommit timeout fired before the
  bootstrap's prevote could come back.
- **From round 234 on, the wedge is structural, not a race.** The
  bootstrap prevotes locked `3b98` every round (1,072× locked=true)
  while proposing newly-mined blocks. The VM votes the proposal it
  holds. No polka can ever form after 233: `3b98` can reach at most
  1,365 (bootstrap alone); any other block at most 1,635 (VM alone);
  quorum is 2,001.

### 2.2 The lock: how it pins the vote, and why it cannot release

The lock is set in exactly one place: `Engine::take_precommit`
(`engine.rs:1433–1445`) — when the node precommits a non-nil hash it
stores `LockedValue { block_hash, round }`. Once locked, the node's
prevote is pinned by `prevote_choice` (`engine.rs:1311–1325`): it
prevotes the locked hash unless a prevote quorum (polka) for another
hash exists in a round strictly after the lock round
(`has_polka_between`, `engine.rs:929–940`). A quorum needs 2,001
power; the VM alone is 1,635. So the exit needs the bootstrap's own
prevote for the other hash in some round — but the bootstrap will not
prevote it while locked unless that polka already exists. **Circular:
the lock can only be released by the very votes it forbids.** Other
exits do not exist: `precommit_timeout` precommits nil and does not
clear the lock; `advance_round` keeps the lock; only
`advance_height` clears it, and the height never advances. The lock
is therefore permanent for height 380 under the current code, given
the observed behaviour.

A second, structural point: `LockedValue` stores **only the hash and
the round** (`engine.rs:106–113`) — not the block. The engine drops
the proposal every round (`advance_round` clears `self.proposal`).
So the bootstrap is locked on a value **it no longer possesses and
cannot re-propose**, while its miner has moved on to new blocks. The
lock remembers a hash; the network has forgotten the block. That
asymmetry — sticky vote, perishable proposal — is the core design
flaw behind this wedge. (Coordinator-verified by grep:
`LockedValue` appears only in `engine.rs` plus its `lib.rs`
re-export; no serde/bincode persistence, no state storage — the lock
is in-memory only and dies with the process. See §7 for what that
does and does not imply.)

Each side's solved block lives only ~30 s: `MINER_IDLE_REJOB_DELAY`
is 30 s (`node.rs:162`); a solved job whose block has not finalized
within 30 s of the miner going idle is retired and a fresh job is
prepared. The logs show the metronome directly (12 retirements on
the bootstrap, 6 on the VM in the preserved logs, all ~30.03–30.08 s
idle). Consequence: **the frozen winner is a perishable value** — it
is re-proposed only while the winner's job lives (~15 rounds from
solve); the freeze has no notion of job lifetime.

### 2.3 Vote accounting: discards are structural, not noise

`Engine::on_vote_inner` (`engine.rs:1531–1620`) requires an exact
round match (`WrongRound`, `engine.rs:1557–1562`) — no window, no
grace; votes never trigger round jumps. Measured in the preserved
logs (all height 380):

| File | Prevote accepted | Prevote WrongRound | Precommit accepted | Precommit WrongRound | Round ends | Polkas |
|---|---|---|---|---|---|---|
| `1311-baseline.log` | 235 | 67 (22%) | 50 | 232 (82%) | 300 | 0 |
| `1306-post-restart3.log` | 108 | 67 (38%) | 50 | 112 (69%) | — | 0 |
| `1252.log` | — | 104 WrongRound total | — | — | — | 0 |

Precommits are cast at round end, so they almost always arrive after
the peer has advanced a round: 69–82% WrongRound. Two consequences:
**a precommit quorum can essentially never form across the 1-round
offset**, even if a polka formed; and after a VM restart the desync
is extreme (the bootstrap's round counter in the 700s–800s while the
restarted VM's is at 0–24, so every bootstrap vote is discarded until
the VM's engine jumps forward on higher-round proposals). The Part E
measurement (24–37% WrongRound) is therefore not only still live —
it is the good case (phase-locked). The tally itself is still correct
for votes that do arrive in-round (per-voter map, equivocation
exclusion), so this is a liveness problem, not a counting bug.

### 2.4 Quorum math

`quorum_threshold(total) = floor(2·total/3) + 1`
(`lib.rs:162–166`), the smallest power strictly greater than
two-thirds. For total bonded 3,000: `floor(6000/3) + 1 = 2001`.

- VM alone: 1,635 < 2,001. Cannot polka, cannot precommit-quorum.
- Bootstrap alone: 1,365 < 2,001. Cannot polka, cannot
  precommit-quorum.
- Both, same hash: 3,000 ≥ 2,001. Polka + precommit quorum possible.
- Both, different hashes (the live state): max single-hash power
  1,635. Nothing can ever finalize.
- Nil: max 1,635 (the bootstrap never prevotes nil while locked on
  `3b98`). A nil polka is also unreachable.

**There is no single-node-vote pattern that can ever finalize height
380.** Finalization requires both nodes prevoting *and* precommitting
the same hash in the same round. Since the bootstrap's prevote is
pinned to `3b98` by its lock (§2.2) and `3b98` is no longer proposed
by anyone, the height cannot finalize under any proposal schedule.
This is a proof from the code + observed lock, not a probabilistic
claim.

## 3. Why ADR-107 cannot fix this wedge

### 3.1 The freeze/void cycle, measured on both sides

**Bootstrap side (journal): 5 complete freeze/void cycles, 504
standdown lines over 35 distinct rounds, 0 refreezes:**

| # | Freeze (round, UTC, winner, own) | Standdown rounds (lines) | Void (round, UTC) |
|---|---|---|---|
| 1 | 392, 05:41:08, `4883..24dd`, own `63e9..5899` | 461–471 (163) | 471, 05:43:54 |
| 2 | 609, 05:48:46, `247c..eb7f`, own `fcc8..81fb` | 617–631 + 703 (217) | 703, 05:52:04 |
| 3 | 904, 05:59:08, `124c..ad6a`, own `c96b..db3d`/`cc1f..60f8` | 948 (13) | 948, 06:00:41 |
| 4 | 1025, 06:03:23, `146e..912d`, own `5a42..f5eb` | 1065 (10) | 1065, 06:04:48 |
| 5 | 1276, 06:12:13, `0514..804b`, own `9d69..0b6b` | 1283–1288 (101) | 1288, 06:12:38 |

The 5 freeze rounds are exactly 5 of the 6 rejected propose-race
rounds (392, 609, 904, 1025, 1276); the 6th rejection (round 1128)
froze nothing because round 1128 has NO round-end line — it ended by
proposal jump, so `on_round_end` never evaluated it. Every freeze
winner is the min-hash of its round's candidate set. The bootstrap
DOES stand down — it just keeps voting its lock while doing so: it
prevotes locked `3b98` in every round including standdown rounds.

**VM side (preserved logs): 1 cycle** — freeze at end of round 1219
(winner `6d45..e6e2`, candidates=2), standdowns 1/15/21 lines in
rounds 1225/1226/1227, void at 1227
(`reason=empty-standdown-round`), VM re-proposes its own block
`31ec..8eae` at 1228. The 1219 freeze formed when both candidate
doors were open in one round (the bootstrap's `6d45` proposal arrived
at 649 ms and was accepted; the VM's own attempt for its job-4 block
`X` was rejected at 903 ms — `held_peer=true` — and the job was
dropped). The 1219 candidate `X` is unrecoverable from the logs (the
propose-race line carries no hash); only its bound is known
(`X > 6d45..` by min-hash). `31ec` was mined later (~1225), so there
is no min-hash violation — only an unlogged hash.

**The cycle, round by round (window A, baseline rounds 1212–1230):**
rounds 1212–1218 the bootstrap proposes `6d45` each round and the VM
prevotes it (tally `{3b98:1365, 6d45:1635}`); round 1219 freezes;
rounds 1220–1224 the VM has no solution and keeps prevoting `6d45`;
rounds 1225–1226 the VM's new solution `31ec` arrives, it stands
down (still prevoting `6d45`) — **these are the clean
single-proposer rounds ADR-107 promises, and they change nothing**,
because the bootstrap's prevote is `3b98`, not `6d45`; round 1227
the bootstrap's `6d45` proposal does not arrive (its mining job hit
the ~30 s stale retirement — the bootstrap ran NO propose race that
round), the VM's engine holds no proposal so it prevotes nil, and
the freeze voids; rounds 1228–1230 the VM re-proposes `31ec` and
the split resumes.

The standdown does NOT transfer the stood-down node's vote to the
winner: the stood-down node keeps prevoting whatever proposal it
holds (the winner's block, while it keeps arriving). The winner's
block stops arriving deterministically — its proposer retires the
mining job after ~30 s and stops re-proposing it — so the next
standdown round has no candidate at all and voids. The tie-break's
design assumption ("both nodes prevote the same block" after
standdown) fails exactly when one node is locked on a block that is
never re-proposed.

### 3.2 The tie-break is structurally blind to a lock-split

A freeze fires only when, at a timeout round end, `!polka &&
seen[engine_round].len() >= 2` — it counts *proposals in play*. A
lock-split presents one proposal and two prevote values, so the
trigger condition cannot see it: in the 1306-log window (rounds
1066–1077, the "13:01" window) the tally splits every round yet no
freeze ever fires, because the VM contributes zero own candidates (it
holds no pending solution — its job is retired/solving) and one
candidate is not a split. No freeze *should* fire there under the
current rules — and none does. Likewise no refreeze fires in rounds
1228–1239 (the bootstrap proposes nothing between jobs, so the
candidate count is 1). The two nodes' solution windows are
anti-aligned: each side holds a live solution for ~15 rounds per
solve cycle, phase-shifted, so rounds where both candidate doors are
open are rare — one such round (1219) in the whole preserved VM
corpus.

**Asymmetric knowledge.** ADR-107 says "both nodes necessarily know
both hashes". Live, that premise is false: a node's own proposal is
broadcast only if its own engine accepts it first (`propose_block`,
`node.rs:1613–1643`, returns `None` on rejection and nothing is
broadcast). At round 1219 the VM's attempt for `X` was rejected
locally (its engine already held `6d45`), so `X` was never broadcast
and the bootstrap never learned it. Exactly the loser learns both
hashes and only the loser can freeze. (Worker B's §10 predicted the
bootstrap never froze — worker A's journal analysis refutes that:
the bootstrap froze 5 times. The prediction is recorded here as
wrong, the measurement as right.)

### 3.3 ADR-107 claims falsified by the live wedge

1. **"Both nodes prevote the same block" / "both nodes agree on the
   minimum block hash"** (FINDINGS.md §4; DECISIONS.md:6623). Each
   node freezes the min of *its own* candidate set, and the sets are
   asymmetric by construction (§3.2). Worse, agreement on a winner
   is irrelevant when the winner's *prevote* is locked elsewhere:
   rounds 1225–1226 are the counterexample, observed live.
2. **"The loser … still prevotes/precommits — so the winner's block
   gets its prevote at once"** (DECISIONS.md:6623). `prevote_choice`
   (`engine.rs:1311–1335`) never consults the frozen winner; the
   loser's prevote is the round's first-seen proposal or nil. Round
   1227 (nil) is the counterexample, observed live.
3. **"The freeze persists until the height finalizes; it is VOIDED
   only when a stand-down round ends with zero candidates (the
   winner's block stopped arriving…)"** (DECISIONS.md:6623). The code
   matches literally, but the parenthetical interpretation is wrong
   live: zero recorded candidates in one round also means the
   proposal arrived late, arrived stale-round, or was gossip-deduped.
   The void fired on a winner that was alive and re-proposing (it had
   been accepted in rounds 1225–1226 and its proposals resume at
   1289).
4. **"Both nodes necessarily know both hashes (they received each
   other's proposals — that is the measured wedge signature, 558
   unresolved rejections)"** (DECISIONS.md:6623, "Why min-hash"). The
   558 rejections were counted per node from *its own engine
   rejecting its own proposal*; a locally-rejected proposal is never
   broadcast, so the peer never learns that hash. The freeze at 1219
   (VM-only; the bootstrap's set was `{6d45}`) is the live
   counterexample.
5. **"The only remaining failure mode is the winner's block never
   being delivered at all"** (DECISIONS.md:6623, "Why this restores
   liveness"). The live failure mode is different and unlisted: the
   winner's block *is* delivered and prevoted by the loser, and the
   height still cannot finalize, because the *winner-side node is
   locked on a third value* and prevotes that instead. The ADR's
   liveness argument assumes the winner prevotes its own block; the
   lock rule (which the ADR explicitly leaves untouched) breaks that
   assumption.
6. **"0 voids in 538 heights" / "Void path never fired live"**
   (FINDINGS.md §4.1). True of the verification runs; false of the
   live chain, where the void fired 6 times (5 bootstrap + 1 VM) and
   each time cost the whole freeze — the height never recovered. The
   verification never exercised the void under a lock-split, because
   the verification runs had no locked node. The honest limit stated
   in FINDINGS ("wedge-regime vote fate is still unobserved") now has
   its first observation, and it contradicts the "worst case one
   wasted round" claim.
7. **"One empty round is wasted when the frozen winner's job is
   retired mid-stand-down (void, then normal racing)"** (ADR-107,
   "Known limits (d)"). Understated live: the void did not cost one
   round — combined with the lock, it returned the height to the
   pre-freeze attractor permanently.

### 3.4 What the code analysis got right, and what it did not

Worker B's mechanism (proposal-vs-LOCK split, lock circularity,
stand-down suppresses only the proposal, void on a single missed
round) is confirmed in full by worker A's independent journal
analysis. Three of B's §10 open questions are now answered by A:
(1) the lock-acquisition round is 233 (the only prevote polka); (2)
the round-1227 proposal miss was "not sent" (the bootstrap's `6d45`
job retired — no propose race that round); (3) the bootstrap DID
freeze (5 times) — B's prediction that it never froze was wrong.
The remaining open questions from the logs: the VM's precommit
timeout being shorter than the vote round-trip (the round-233 miss);
the 356-byte VM-vs-bootstrap `chain.log` size difference with
identical state roots (same pattern as Part E, 1,246 bytes there);
the VM's first runs' freeze/void cycles, lost with the truncated
logs.

## 4. The fix — ADR-108 (locked node re-proposes its locked value)

ADR-108 (`DECISIONS.md`, appended after ADR-107): **the locked node
re-proposes its locked value** — Tendermint's standard
locked-proposer rule, which this codebase never implemented for PoW
mode — **plus two complements**: void only after K=3 consecutive
stand-down rounds the winner missed, and the loser prevotes the
frozen winner from memory. PoW only. No chain parameters changed.
ROUND_TIMEOUT unchanged (2 s).

### 4.1 Primary: locked re-proposal

- `crates/sicash-consensus/src/engine.rs` — `LockedValue` now retains
  the locked **block** (`block: Option<Block>`), set in
  `take_precommit` when the node holds the proposal for the polka
  hash; `None` when the lock was taken on a polka for a hash whose
  proposal was never held (then the node degrades to today's
  behaviour). New accessors: `locked_block()`, `is_locked()`,
  `proposal()`. Cleared with the lock on `advance_height`; survives
  `advance_round` (the per-round proposal is cleared by it).
- `crates/sicash-node/src/node.rs` — `act()`, PoW arm: when locked
  with a retained block and the engine holds no proposal this round,
  the node re-proposes the locked block at `propose_round()`,
  promptly (no ADR-106 jitter wait — it must reach the peer before
  the peer's jitter expires so the peer adopts it first-seen), and
  records it as a tie-break candidate. While locked, the mined branch
  is skipped entirely (the prevote is the locked value regardless, so
  a mined proposal could only lose the race and drop the job on
  rejection); job + solution survive.

Safety: the locked value already had a prevote polka once (that is how
the lock formed), so re-proposing it cannot create a second
finalizable value; the `check_proposal_valid` guard still applies to
tie-break candidates. If both nodes are locked on the same value,
both propose it immediately each round; the first-seen loser of that
race falls through to the mined branch only if unlocked — while locked
the mined branch is skipped, so no job is dropped; the height
finalizes on the locked value the same round.

Expected effect (live shape): the bootstrap re-proposes `3b98` every
round; the VM's candidate set becomes `{own, 3b98}`; the tie-break
freezes on `min(3b98, own)`; the VM stands down and prevotes `3b98`
(its engine holds it first-seen); the bootstrap prevotes `3b98`
(locked); polka 3,000 → both precommit `3b98` → finalize → lock
clears on height advance.

### 4.2 Complement (a): void only after K=3 stand-down rounds the winner missed

`crates/sicash-node/src/tiebreak.rs` — `TieBreak` gains a
`winner_absent_streak` counter and
`VOID_AFTER_EMPTY_STANDDOWN_ROUNDS: u32 = 3`. The void fires only on
the third consecutive stand-down round in which the frozen winner's
block did not arrive; the winner arriving, or any round the node did
not stand down in, resets the streak. Live round 1227 voided the
freeze on the first missed round (the winner's job hit the ~30 s
stale retirement); with K=3 that freeze survives. Cost when the
winner really is dead: at most two extra wasted rounds (~4 s) per
height. The void path is NOT removed: without any void, a freeze on
a truly retired winner would stand the loser down forever.

The count is keyed to the WINNER's absence, not to zero candidates
(refined during verification — see §5.3): a round in which some other
block arrives but the winner's does not is still a round the winner
missed. Counting zero candidates instead let a live non-winner
candidate keep a dead winner's freeze alive forever — the locked
node's re-proposal arrived every round while the frozen winner was
retired, and the loser stood down for it for 40+ rounds.

### 4.3 Complement (b): loser prevotes the frozen winner from memory

`engine.rs` — new `prevote_fallback: Option<Proposal>` field.
`prevote_choice` prevotes the fallback (subject to the same
future-timestamp rule as a proposal) when unlocked with no proposal
held. The fallback is NEVER consulted for the first-seen decision
(`on_proposal` untouched) or by `prevote_timeout` (deliberately
untouched: `take_prevote` runs on every `act()` tick, so a set
fallback is always prevoted before any timeout fires); it is cleared
on height advance. `node.rs` — the node retains the winner's full
proposal (`winner_proposal`, plus `last_valid_competitor` for the
duplicate-rejected-but-valid case), sets it when a validated
proposal's hash is the frozen winner or at freeze/refreeze time from
the competitor / held proposal, clears it on void and on height
advance, and syncs the engine fallback every tick in `act()` before
the prevote step. If the node does not hold the winner's block, it
still prevotes nil (it must not prevote a hash it cannot help
finalize; when a polka later forms for the retained hash,
`finalize_by_hash` records pending finality and finalizes when the
proposal arrives — the existing path). This closes the exact
round-1227 hole: the loser's prevote would have been `6d45` instead
of nil. It is the correct completion of ADR-107's "the winner's block
gets its prevote at once" claim, which is currently conditional on
delivery.

### 4.4 What the fix does not change

No chain parameters, wire format, or finalization rules change. No
designated-proposer revival. The void path is kept (hardened, not
removed). Vote counting, the per-round first-seen rule, and the lock
rule itself are untouched — the fix adds a proposal path for the
locked value and a prevote memory for the frozen winner; it does not
change what counts as a quorum or what finalizes. Not wire-breaking
and not consensus-breaking in the wire/finalization sense — but
proposal selection (locked re-proposal) and prevote selection
(fallback) behaviour change, so liveness still requires ALL
validators on the fix: **fresh launch only, never upgrade**.

## 5. Verification — the fix breaks a reproduced wedge

Full tables: `mechanism-verification.md` (363 lines). Harness + run
artifacts: `~/workspace/sicash-latency-runs/partf-fix/` (prevention
runs, wedge runs, campaign logs) and
`~/workspace/sicash-latency-runs/partf-repro/` (worker C control
baseline).

### 5.1 Unit tests + neuter

8 new tests (3 engine, 3 tiebreak, 2 node) + 3 updated tests, all
green by name (coordinator re-ran the 4 decisive ones individually:
`locked_node_reproposes_locked_block_and_finalizes`,
`standdown_loser_prevotes_frozen_winner_from_memory`,
`void_when_winner_absent_but_other_candidates_arrive`,
`void_after_three_empty_stand_down_rounds_not_one` — all pass).
**Neuter:** with the locked re-proposal forced off in `act()`
(`locked_block()` replaced by `None`), the wedge test
`locked_node_reproposes_locked_block_and_finalizes` FAILS on the
"round 1 must re-propose the locked block" assertion (the node
proposes its mined block instead and the height never finalizes);
neuter reverted. The test is structurally non-vacuous (read by the
coordinator): step 3 asserts both that NO mined proposal is emitted
and that the locked-block proposal appears within 10 s, so it cannot
pass without the fix.

### 5.2 Full suite (coordinator's own runs, final tree)

- `cargo test -p sicash-consensus --lib --release -- --test-threads=1`
  (serialized — the parallel run OOM-kills on this VM):
  **106 passed, 0 failed, 0 ignored** (439 s).
- `CARGO_BUILD_JOBS=1 cargo test --workspace --exclude
  sicash-consensus --release -- --test-threads=1`: **504 passed,
  0 failed, 1 ignored** (bridge 28, core 265, economics 25,
  mempool 15, modules 20, networking 25, node bin 101,
  integration targets 1+1+2+9+1+11).
- **Combined workspace total: 610 passed, 0 failed, 1 ignored**
  (previous total 602; +8 is the new tests: 3 engine + 3 tiebreak +
  2 node). The count arithmetic checks: consensus 103→106, node bin
  96→101, everything else unchanged.
- The fixed release binary reproduces exactly from the tree:
  coordinator's `cargo build --release -p sicash-node` gives SHA256
  `b171d5fd182ce228ccaf6146f76eecc16cf69192da09e863f5c7c7b98fc4a9fb`,
  identical to the tested build 2 and to
  `~/workspace/sicash-partf-fix-binary/sicash-node`. The 2 build
  warnings are pre-existing (`tls.rs` dead code,
  `rpc.rs` unused `mut`) — not from this change.

### 5.3 Constructed wedge-unblocking demonstration (the decisive check)

Worker C's control runs never reproduced the wedge locally (0 wedges
in 600 heights) and the live void signature never fired locally (the
proxy delays but never drops). So instead of waiting for a stochastic
wedge, the wedge is CONSTRUCTED deterministically with a one-way
proxy hold (`wedge-testnet.py`, chain `...9364`, same stakes/quorum/
latency): hold node1→node0 from t=20 s for 60 s. Node1 still sees
node0's votes and locks on node0's block (prevote polka in node1's
tally, node0 precommits nil); node0 never sees node1's votes, so
nothing finalizes. The hold lasts 60 s so node0's mining job for the
locked block retires on the ~30 s stale timer — node0 cannot
re-propose the locked block itself after the lift, so only the FIXED
node's re-proposal can break the wedge. Then lift and observe 150 s.

| Run | Binary | Verdict |
|---|---|---|
| WEDGE-old | live `d84d133c…` | **wedged** — height 7 stuck 150 s after lift; node1 prevoted locked `86f4` 72×, 0 polkas |
| WEDGE-fix | fix build 1 `19bcc1dd…` | **unwedged, 88.1 s after lift** — finalized on locked hash `c246…` (prefix match) |
| WEDGE-fix2 | fix build 2 `b171d5fd…` | no wedge constructed (no lock formed during hold — stochastic construction, not a fix failure) |
| WEDGE-fix3 | fix build 2 `b171d5fd…` | **unwedged, 6.0 s after lift** — finalized on locked hash `2158…` (prefix match) |

**Why 88.1 s, not a few rounds** (investigated round-by-round before
any claim was made): (1) min-hash freezes on the peer's smaller live
blocks — the locked hash `c246` is high (0xc2), so node0 kept
proposing its own blocks until a job rotation produced one larger;
(2) **a real Fix-1 × Fix-2 interaction**: the locked node's
re-proposal arrived every round, so the first void rule
(zero-candidate rounds) never fired and the loser stood down for a
retired winner 40+ rounds — **fixed by refining the void to count
rounds the winner missed**, with a new discriminating unit test; (3)
round-phase shift (~0.9–1.9 s) made re-proposals arrive a median
1641 ms into the peer's round. The 6 s run also had a low locked hash
(0x21), so 88→6 s is not a clean A/B of the refinement — reported
honestly in the doc. The 88 s run was not re-run on the refined
binary at wedge level; the unit test isolates the refinement.

**Why there is no binary-swap un-wedge demo.** Option (i) in the
brief — start from a locally reproduced wedge on the current binary
and show the fixed binary un-wedging it — is not demonstrable by
restarting nodes: the engine lock is **in-memory only** (no
persistence of `LockedValue` anywhere in the node; coordinator
verified by grep — the lock lives in `Engine::locked` and dies with
the process). A restart clears the lock, so any post-restart
finalization would prove the restart, not the fix. The deterministic
wedge-break evidence is therefore the node-level test in §5.1 (a live
locked node, same process, no restart: no re-proposal → no
finalization; with the fix → finalization on the locked block), plus
the constructed wedge runs above. A local wedge reproduction on the
current binary would also only re-confirm worker C's control
baseline, not add fix evidence.

### 5.4 Prevention runs (fix vs control)

Campaign `run-fix.sh` (fixed binary build 2, `b171d5fd…`), 600 heights
total, chain `...9363`:

| Run | Latency | Heights | Wedges | Stalls | Rej/h | Freezes | Standdowns | Voids | WrongRound | Polka=none |
|---|---|---|---|---|---|---|---|---|---|---|
| FIX-L300-s1 | 300±75 ms | 200 | 0 | 0 | 0.151 | 118 | 50 | 0 | 36% | 86% |
| FIX-L300-s2 | 300±75 ms | 200 | 0 | 0 | 0.181 | 110 | 43 | 0 | 33% | 80% |
| FIX-L50-s1 | 50±10 ms | 200 | 0 | 0 | 0.206 | 20 | 7 | 0 | 27% | 62% |
| Control L300-s1 | 300±75 ms | 200 | 0 | 0 | 0.392 | 114 | 55 | 0 | 37% | 75% |
| Control L300-s2 | 300±75 ms | 200 | 0 | 0 | 0.357 | 110 | 55 | 0 | 42% | 73% |
| Control L50-s1 | 50±10 ms | 200 | 0 | 0 | 0.251 | 52 | 21 | 0 | 35% | 60% |

Split rate roughly halves vs control (0.15–0.21 vs 0.25–0.39);
freeze/standdown/void counts keep the same shape; no liveness
regression (0 stalls in 600 heights). The likely cause of the lower
split rate is the two complements working as designed (K=3 void keeps
freezes alive through delivery misses; prevote-from-memory lets the
loser converge on the winner's block in-round) — stated as
hypothesis, not proven; the runs were not designed to isolate it.
**Honest limit, repeated: 0 wedges is already the local control
result, so these runs prove no-regression, not prevention.** The
locked re-proposal path engaged exactly once in the wild:
FIX-L50-s1 height 180, node0 locked on `6234..58ff`, re-proposed it,
height finalized on that hash 0.28 s later.

### 5.5 Reproduction baseline (worker C) — the negative result

Local 2-node testnet, live Part F binary (SHA verified `d84d133c…`),
Part F stakes (1,635/1,365, quorum 2,001), fresh test chain id
`...9362`: **0 wedges in 3 runs / 600 heights (610 incl. smoke)**.
The live standdown-then-void signature also never appeared locally
(0 voids in 600 heights; 224 freezes at L300, 0 voids, 0 refreezes).
Split rate ~0.37 rej/height @ L300 matches the Part E fix
verification (0.32). **Baseline a fix must beat:** 0 wedges is
already the local result — the discriminating local metrics are split
rate (~0.37), freeze success (224/224 frozen heights finalized, 0
voids), and WrongRound rate (~38%). Honest limits: 0/3 runs cannot
distinguish "fix holds" from "tail not sampled" (P(0 wedges | 1-in-4
runs rate) = 0.75³ ≈ 0.42); the 500-height single-run target was not
attempted (DAA ramp, ~4–5 h); live latency was never measured (L300
is the known-wedging condition from Part E, L50 proxies the tunnel
path). The local proxy only delays, never drops, so a winner's
proposal always arrives eventually; live, the winner's proposal
evidently missed a whole round (delivery loss / ~30 s job retirement
/ round-phase offset). Whether the live void is a rare tail event or
a live-only effect is the key open question the local baseline cannot
answer — and the live logs (§3) answer it: it is the job-retirement
delivery miss, observed.

### 5.6 Honest limits (all of them)

- Convergence time after the lift is not bounded to a few rounds: it
  depends on the locked hash's rank (min-hash freezes on the peer's
  smaller live blocks until its job rotates above the locked hash)
  and on round-phase shift between the nodes (re-proposals arrived a
  median 1641 ms into the peer's round in the slow run). Observed:
  6 s for a low locked hash, 88 s for a high one. The fix guarantees
  the wedge breaks (the locked value is re-proposed every round
  forever), not that it breaks fast. A lock-aware tie-break or
  round-phase alignment could speed it; neither is in this fix.
- The node-level wedge test is deterministic and single-height: it
  proves the mechanism (locked re-proposal → peer adoption →
  finalization) in the exact live shape, but it is a scripted peer,
  not a live network — delivery timing, WrongRound discards, and the
  anti-aligned job cycles of the live chain are not in it.
- Testnet prevention runs are stochastic: the wedge is rare (~1 in 4
  L300 runs pre-ADR-107, ~1 in 700 heights), so 200-height runs
  showing 0 wedges are consistent with both "fix works" and "no wedge
  would have formed anyway". Their value is (a) the fix does not
  regress liveness/throughput vs control, and (b) engagement counts
  (`locked re-propose` lines, freezes/voids) showing the new paths
  actually run.
- The fallback retention has a known gap: if the frozen winner is the
  node's OWN block, rejected locally and never broadcast, no side
  retains it and the fallback stays empty (pre-existing ADR-107
  asymmetric-knowledge limit, worker B §5). The freeze then voids
  after K=3 empty stand-down rounds as designed.
- `locked re-propose` proposes promptly without jitter: if BOTH nodes
  are locked on the same value, both propose it immediately each
  round; the first-seen loser of that race falls through to the mined
  branch only if unlocked — while locked the mined branch is skipped,
  so no job is dropped; the height finalizes on the locked value the
  same round.
- The 88 s wedge run was not re-run on the refined binary at wedge
  level — the campaign's prevention runs (§5.4) are the remaining
  testnet evidence, and the unit test isolates the refinement.

## 6. Rejected alternatives

| Alternative | Why rejected |
|---|---|
| Adjacent-round vote/proposal acceptance, or vote re-broadcast on timeout (worker B Fix 4) | Treats the symptom the Part E investigation already measured (24–37% WrongRound) and would raise in-round acceptance — but in the phase-locked window prevotes already mostly land in-round (78% accepted), and **no** vote-accounting change can fix the lock-split: the bootstrap's prevote for `3b98` is *accepted* every round (tally `1365/2001`); it is not being discarded. The votes that matter are all arriving. Highest risk: the exact-round rule is load-bearing for per-round first-seen and double-sign logic. Keep as hygiene for a later change, not a fix for this wedge. |
| Preventive anti-stranding (worker B Fix 5): re-broadcast a precommit when no precommit quorum follows within N rounds; log the lock prominently; or take the lock only once a precommit quorum is observed | Preventing the stranding would have avoided this wedge entirely (the lock formed correctly and then stranded because the *precommit* quorum was lost to WrongRound discards, §2.3). But it cannot un-wedge height 380 now — the lock already exists — so it is prevention for the next launch, subordinate to Fix 1. Taking the lock only on an observed precommit quorum changes Tendermint lock semantics and needs a safety proof; listed as an idea to evaluate, not a recommendation. |
| Designated proposer per round | Still rejected (ADR-107): outsider chicken-and-egg vs ADR-064 auto-bonding, small-miner degradation, a down designated proposer stalls every round. No new evidence for it appeared. |
| Remove the void path entirely | Rejected: without any void, a freeze on a truly retired winner stands the loser down forever (the winner never re-proposes, the loser never proposes, the height never advances — the exact freeze the void was written to prevent). The void is hardened (K=3, winner-missed), not removed. |
| Restart the bootstrap to clear the lock | Not a fix and out of scope: the lock is in-memory only, so a restart would clear it — but the split process would still be live and the chain could re-wedge on the next lock stranding. The host service is never restarted by policy (the watchdog is forbidden from touching it), and this investigation was read-only. The durable path is the Part G fresh launch (§7). Noted here so the option is on the record, not recommended. |
| Jitter-gate repair + widen window | Still probabilistic (ADR-107 alternative (1)); the live failure is not a jitter failure at all — it is a lock the jitter never touches. |

## 7. Fresh-launch plan — Part G (suffix 0x07), for Boss's approval

**No launch happens on this plan alone — Boss's explicit approval is
required, as for Parts D, E, and F.**

- **Chain id `6001401926297059335`** (suffix `0x07`,
  `0x5349434153480007`, constant `PUBLIC_TESTNET_CHAIN_ID_6` in
  `crates/sicash-core/src/types.rs` + pinning test, mirroring the Part
  D/E/F pattern). Part F (`...9334`) is abandoned at height 380; no
  state, token, or validator carries over.
- **Binary:** HEAD after this investigation (ADR-108 fix) + 1
  chain-id-constant commit on top (local only). Record SHA256; verify
  `cargo test --workspace --release` green before deploying
  (consensus lib serialized `--test-threads=1` if OOM-killed).
  Expected fixed-binary SHA from this tree (before the chain-id
  commit, which does not affect the node binary — the chain-id
  constant is test/genesis-only): `b171d5fd…` (coordinator-rebuilt
  and matched).
- **Genesis params UNCHANGED:** epoch 1,440, pool 14,384/day, halving
  730, burn 500/solution, H=43,200 / S=100,000, min bond 1,000, cap
  100. Same genesis script (`scripts/make-public-genesis.sh`) +
  genesis check as Parts D/E/F.
- **Host 147.5.119.52:** archive Part F chain.log + genesis FIRST
  (`/home/ubuntu/sicash-partf-archive/`, per the Part C/D/E pattern),
  then wipe datadir + redeploy. Remember the Part D deploy fix: `init`
  writes `listen_addr 127.0.0.1:9333` — sed to `0.0.0.0:9333` before
  (re)start. **Bootstrap starts WITHOUT `--agent`** (Part D agent.log
  spam defect).
- **Sequence (per the Part D/E/F pattern):** bootstrap mines +
  finalizes alone first (verify: height advancing, `healthy: true`,
  bonded math `100 + 5×height`); then VM node joins via tunnels
  19333/19443 (keepalives REQUIRED), faucet 1,000,000, VM bond 1,000;
  verify both nodes healthy, same height/root; then watch the chain
  for a meaningful stretch — past height 380, where Part F wedged —
  before handover. **Note:** the VM node is currently DOWN (cell
  replacement, §1) and the watchdog is PAUSED — the launch rebuilds
  tunnels + VM node from scratch, so no separate restore is needed
  first.
- **Watchdog MUST be updated at launch:** body currently pins the
  Part F binary + SHA256 `d84d133c…` and is DISABLED. Repoint to the
  Part G binary + new SHA256 and chain `...9335`, reset
  `watchdog-state.txt`, re-enable only after the launch verifies —
  otherwise it will restore the wrong binary. Keep the stall signal
  on the bootstrap's `seconds_since_last_block` (fixed at the Part E
  launch). Also note for the next launch: each watchdog restart
  truncates `/tmp/vm-join-partf.log` — a future investigation's
  evidence capture must copy the live log FIRST, before any restart.
- **Launch record** per the Part D/E/F pattern
  (`docs/testnet/genesis-launch-2026-12-03-partg.txt`, named by the
  real launch date) with the full restore runbook for the Part G
  binary + commit local only.
- Q-22, unbonding terms, and every other open item are NOT decided
  by this launch.

## 8. Coordinator verification and commits

Independently verified by the investigation coordinator (not just the
workers):

- **Evidence:** all files present in `evidence/` with the hashes in
  `evidence/README.md` (worker A inventory re-checked: bootstrap
  journal 27,705 lines, bootstrap/VM chain.logs, 4 VM vote logs, 8
  health/status files, `ANALYSIS-vote-logs.md`); rejection/vote
  counts re-checked against the brief (bootstrap 1,072 locked
  prevotes for `3b98`, exactly 1 precommit at round 233; VM 0
  precommits, 545 round ends all polka=none). The 718-sequence
  provenance established by the coordinator's own grep (string
  `336b` in no preserved file) and reconciled in §1. The live state
  at the end of the investigation verified by the coordinator's own
  read-only checks (bootstrap alive alone at 380 via a rebuilt 19443
  tunnel; VM node down, cell replacement ~14:40 +07).
- **Code analysis:** `code-analysis.md` (906 lines) read in full; its
  lock mechanism, freeze/void reconstruction, and vote accounting
  are the basis of §2–§3 above. Its §10 open questions 1–3 are now
  answered by worker A (lock round 233; round-1227 miss was "not
  sent"; the bootstrap DID freeze 5× — B's prediction otherwise is
  recorded as wrong in §3.4).
- **Vote-log analysis:** `evidence/ANALYSIS-vote-logs.md` read in
  full; its window-A table matches worker B's reconstruction exactly;
  its 5-cycle bootstrap table and round-233 origin are the basis of
  §2.1 and §3.1.
- **Latency reproduction (worker C):** `partf-repro/README.md` read;
  run artifacts under `~/workspace/sicash-latency-runs/partf-repro/`
  (3 runs + smoke, 610 heights, 0 wedges, 0 voids). The negative
  result is reported as a result in §5.5, not hidden.
- **Mechanism:** `mechanism-verification.md` (363 lines) read in
  full; its fix description, test tables, and honest limits are
  reproduced in §4–§5. The production diff was read by the
  coordinator (`LockedValue` retains the block; `act()` locked
  re-proposal with jitter skipped; K=3 winner-missed void;
  `prevote_fallback` wiring). The 4 decisive new tests were re-run
  by name on the final tree and all pass. The neuter claim was
  verified structurally by reading the wedge test (step 3 asserts
  both "no mined proposal" and "locked proposal appears", so it
  cannot pass without the fix).
- **Full suite, coordinator's own runs:** consensus `--lib`
  serialized **106 passed / 0 failed** (439 s); rest of workspace
  **504 passed / 0 failed / 1 ignored**; combined **610 passed, 0
  failed, 1 ignored**. Baseline 602 (Part F) + 8 new tests = 610.
  The fixed release binary was rebuilt by the coordinator from the
  tree and its SHA256 matches the tested build 2 exactly
  (`b171d5fd…`). The 2 build warnings are pre-existing
  (`tls.rs` dead code, `rpc.rs` unused `mut`), not from this change.
- **Wedge artifacts:** `WEDGE-old` / `WEDGE-fix` / `WEDGE-fix3`
  `SUMMARY.md` files read (old wedged 150 s past lift; fix unwedged
  88.1 s; fix3 unwedged 6.0 s); campaign log shows all FIX runs
  exit 0. `git diff --stat` matches the report exactly (924
  insertions / 40 deletions across the 3 files).
- **Lock persistence:** coordinator-verified by grep — `LockedValue`
  appears only in `engine.rs` (+ `lib.rs` re-export); no serde /
  bincode / state persistence. The lock is in-memory only.

**Commits (local only, no remote, no push):**

- `fca3b3f` — Part F investigation: ADR-108 locked-value re-proposal +
  K=3 void + prevote-from-memory (3 files, +924/−40).
- Docs commit (this commit) — this directory (evidence, code-analysis,
  latency-reproduction notes via worker C artifacts,
  mechanism-verification, FINDINGS.md) + ADR-108 in DECISIONS.md,
  committed immediately after the code commit.

**Live chain untouched by this investigation:** no restarts (except
the three watchdog restarts before the investigation started, all
failed), no redeploy, no binary swap, no state/stake changes; host
access was read-only (journal/scp/sha reads + one diagnostic RPC
tunnel rebuild for the final health check). The watchdog cron remains
PAUSED (paused by the parent at the start of this investigation) and
must be repointed to the Part G binary + SHA and re-enabled only at
the Part G launch (§7). No launch was performed. Q-22, unbonding
terms, and chain parameters were not decided or changed.
