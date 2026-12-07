# Part F wedge — code analysis: why the ADR-107 tie-break failed live

> Worker B (code analysis) for the Part F wedge investigation. Repo HEAD
> `4b4677d` (Part F launch record; ADR-107 code as launched, commit
> `0b4d24e` + investigation `acaa7ac`). READ-ONLY: no code changed, no
> chain contact, no restart. All claims are grounded in the code at this
> HEAD and in the preserved VM logs under
> `docs/vote-split-investigation-part-f/evidence/`.
>
> **Evidence discrepancy — read first.** The task brief cited rounds
> 718–719 with `tiebreak standdown … winner=336b..76eb own=e16b..8dc1`
> and a later hash `8067..44c3`. **None of those round numbers or hashes
> appear in any preserved evidence file** (checked by grep over all four
> logs). The freeze/standdown/void sequence that IS preserved is in
> `vm-node-2026-12-03-1311-baseline.log`: freeze at round 1219
> (`winner=6d45..e6e2`, `candidates=2`), standdowns at rounds 1225–1227
> (`own=31ec..8eae`), void at round 1227
> (`reason=empty-standdown-round`). The brief's hashes presumably come
> from worker A's report of pre-restart rounds whose logs were lost to
> log truncation. Everything below is grounded in the preserved
> 1219–1227 sequence (same shape, same mechanism); where the brief's
> numbers are used they are flagged as unpreserved.

## 0. Verdict in one paragraph

The tie-break did not fail because of a bug in `TieBreak` itself — the
state machine does exactly what ADR-107 says. It failed because the live
split is **not the split ADR-107 models**. ADR-107 models a
proposal-vs-proposal split: both nodes prevote their own proposal, the
loser stands down, the winner's block is the only proposal, both prevote
it, polka forms. Live, the split is a **proposal-vs-LOCK split**: the
bootstrap proposes a rotating series of new blocks (`5a42..f5eb`,
`6d45..e6e2`, …) but **prevotes its locked value `3b98..f171` in every
round** (Tendermint lock rule, ADR-014). The VM (unlocked) adopts the
bootstrap's block and prevotes it — the two nodes' *engines* agree on the
proposal — yet the tally still splits `{3b98:1365, 6d45:1635}`,
polka=none, because the bootstrap's *vote* is pinned to a hash it no
longer proposes and can no longer deliver. The tie-break manipulates
proposals; it never touches votes or the lock, so even a perfect
tie-break round cannot form a polka: rounds 1225–1226 are exactly the
clean single-proposer rounds ADR-107 promises, the loser prevotes the
winner, and the tally is still `{3b98:1365, 6d45:1635}`. The void at
round 1227 is the proximate end of the freeze, not the cause of the
wedge: with the lock in place the height was unwinnable with or without
the freeze. The lock is permanent under the current code (see §1.3):
the only unlock path needs a polka for a different hash in a later round,
which needs the locked node's own prevote for that hash — circular.

## 1. The live regime, as the code + logs establish it

### 1.1 Who is who, and what each hash is

VM validator address `2a15..f9`, bonded stake 1,635. Bootstrap (peer)
validator address `dae5..75`, bonded stake 1,365. Total bonded 3,000,
quorum 2,001 (§6). The VM log's `vote cast` lines are the VM's own
votes; `vote recv … voter=dae5..75` lines are the bootstrap's.

Hash identities are established by a strict discriminator: a hash is a
node's *own* block iff a `propose race … outcome=accepted` line exists
for it (the node proposes its own block through `act()` →
`propose_block`, `node.rs:1499–1545`); a hash the VM prevotes with NO
propose line and AFTER a `proposal recv … proposer=dae5..75` line is the
bootstrap's block, delivered inbound.

| Hash | Identity | Evidence |
|---|---|---|
| `3b98..f171` | Bootstrap's **locked value** (its original height-380 block). It prevotes this every round but proposes it in NO preserved round. | `vote recv=prevote … choice=hash:3b98..f171` in every round of all logs; never a `proposal recv` for it in the preserved windows (the `proposal recv` lines that do appear are for the bootstrap's *current* block, see below). |
| `5a42..f5eb` | Bootstrap's block, 13:06 era. | `vm-node-2026-12-03-1306-post-restart3.log`: VM prevotes it rounds 1066–1077 with no propose-race line for it; `proposal recv … proposer=dae5..75` lines in the same rounds. |
| `6d45..e6e2` | Bootstrap's block, 13:11 era; the ADR-107 freeze winner. | `vm-node-2026-12-03-1311-baseline.log:1126` freeze; VM prevotes it rounds 1212–1226 with no propose-race line for it until the rejected attempt at 1219. |
| `146e..912d`, `42ff..1ab8`, `08bf..4ee9`, `31ec..8eae` | VM's own successive blocks. | Each has `propose race … outcome=accepted` + `vote cast=prevote` for the same hash (e.g. `08bf` rounds 1195–1209, `31ec` rounds 1228–1239). |
| `X` (unknown, > `6d45..`) | VM's job-4 block, attempted once at round 1219, rejected, dropped, hash never printed. | `1311-baseline.log:1122`: `own proposal rejected: a different proposal (6d45…) was already accepted for this round`. The attempt's own hash is not logged (only the existing hash is). Constraint: freeze winner is the min of the two candidates (§4), so `X > 6d45..` in hash order. |

**Correction to the task brief's 13:01 reading:** the watchdog's "VM
prevoting `5a42..f5eb`" is correct as an observation of the VM's *vote*,
but `5a42` is the **bootstrap's** block, not the VM's — the VM is
*adopting* the peer's block (its engine holds it first-seen; see §2).
The split in that window is therefore not "each node prevotes its own
block": it is "VM prevotes the bootstrap's block, bootstrap prevotes its
lock".

### 1.2 Block rotation: every block lives ~30 s

Each side's solved block is re-proposed every round only while its job
lives. `MINER_IDLE_REJOB_DELAY` is 30 s (`node.rs:162`); a solved job
whose block has not finalized within 30 s of the miner going idle is
retired and a fresh job is prepared (`node.rs:1774+`,
`maybe_prepare_mining_job`). The logs show the metronome directly:
`retiring stale solved job 3` at round 1209, job 5 at round 1240
(`1311-baseline.log:1063,1285`); the VM's `vote cast=prevote` histogram
over the 1311 log shows ~10 distinct hashes at ~14–16 rounds each
(`0514`, `08bf`, `146e`, `31ec`, `5a42`, `6d45`, `75a8`, `8848`,
`9d69`, `a77c`). Consequence for the tie-break: **the frozen winner is
a perishable value**. It is re-proposed only while the winner's job
lives (~15 rounds from solve); the freeze has no notion of job
lifetime, and the void rule (§3) is the only place job death is
handled — with a one-round tripwire.

### 1.3 The lock: how the bootstrap got stuck on `3b98`, and why it cannot get out

The lock is set in exactly one place: `Engine::take_precommit`
(`engine.rs:1433–1445`) — when the node precommits a non-nil hash it
stores `LockedValue { block_hash, round }` (`engine.rs:106–113`). A
non-nil precommit requires a prevote polka for that hash in the round
(`precommit_choice`, `engine.rs:1484–1492`). So at some round in the
lost pre-restart era, a prevote polka for `3b98` formed in the
bootstrap's tally: both nodes prevoted `3b98` that round (the VM must
have, briefly — e.g. early in height 380, before its first solution,
when it accepted the bootstrap's `3b98` proposal first and prevoted
it). The bootstrap precommitted `3b98` and locked. The VM evidently did
NOT see the polka in its own tally (the bootstrap's prevote arrived a
round late — the normal WrongRound pattern, §5), so the VM precommitted
nil, no precommit quorum formed, and the height did not finalize — but
the bootstrap kept the lock. **The lock-acquisition round itself is not
in the preserved evidence (no bootstrap-side log exists in
`evidence/`); this paragraph is inference from the code paths plus the
observed vote pattern, flagged as such.**

Once locked, the bootstrap's prevote is pinned by `prevote_choice`
(`engine.rs:1311–1325`):

```rust
if let Some(locked) = &self.locked {
    if candidate == Some(locked.block_hash) { return Some(Some(locked.block_hash)); }
    if let Some(c) = candidate {
        if self.has_polka_between(c, locked.round, self.round) { return Some(Some(c)); }
    }
    return Some(Some(locked.block_hash));   // <-- prevotes the lock, forever
}
```

The only exit is `has_polka_between(c, locked.round, self.round)`
(`engine.rs:929–940`): a prevote quorum for a *different* hash in a
round strictly after the lock round. A quorum needs 2,001 power; the VM
alone is 1,635. So the exit needs the bootstrap's own prevote for `c`
in some round — but the bootstrap will not prevote `c` while locked
unless that polka already exists. **Circular: the lock can only be
released by the very votes it forbids.** Other exits do not exist:
`precommit_timeout` (`engine.rs:1497–1516`) precommits nil and does not
clear the lock; `advance_round` (`engine.rs:1709–1715`) keeps the lock;
only `advance_height` (`engine.rs:1729+`) clears it, and the height
never advances. The lock is therefore permanent for height 380 under
the current code, given the observed behaviour.

A second, structural point: `LockedValue` stores **only the hash and
the round** (`engine.rs:106–113`) — not the block. The engine drops the
proposal every round (`advance_round` clears `self.proposal`,
`engine.rs:1709–1715`; `jump_to_round` likewise, `engine.rs:1265–1271`).
So the bootstrap is locked on a value **it no longer possesses and
cannot re-propose**, while its miner has moved on to new blocks. The
lock remembers a hash; the network has forgotten the block. That
asymmetry — sticky vote, perishable proposal — is the core design flaw
behind this wedge.

### 1.4 The freeze window, round by round (preserved evidence)

`vm-node-2026-12-03-1311-baseline.log`, height 380, all `polka=none`
(300 round-end lines in this file, 0 polkas):

- **Rounds 1210–1211:** VM has no solution (job 3 retired at 1209).
  `vote timeout=prevote … choice=nil`. Bootstrap prevotes `3b98`
  (accepted). No freeze possible: VM records no candidate (§4).
- **Rounds 1212–1218:** bootstrap proposes `6d45` each round
  (`proposal recv … outcome=accepted`, `round_elapsed_ms` 649–1736);
  VM's engine accepts it first-seen (VM has nothing of its own) and VM
  prevotes `6d45` (`locked=false`). Tally `{3b98:1365, 6d45:1635}`.
  Still no freeze: only one candidate per round (`6d45`).
- **Round 1219:** VM's new solution (job 4, block `X`) is ready.
  Bootstrap's `6d45` proposal arrives first (649 ms); VM's attempt at
  903 ms (`propose race … delay_ms=832 … outcome=rejected`,
  `held_peer=true`) is rejected — `own proposal rejected: a different
  proposal (6d45…) was already accepted for this round` — and the
  rejection path **drops VM's job and pending solution**
  (`node.rs:1547–1555`). At round end:
  `tiebreak freeze height=380 round=1219 winner=6d45..e6e2 candidates=2`
  — the only freeze in any preserved log.
- **Rounds 1220–1224:** VM has no solution (`X` dropped). It prevotes
  `6d45` each round from the bootstrap's re-proposals. Freeze stays
  `Kept` (no stand-down was recorded, candidates = 1). Tally unchanged.
- **Round 1225–1226:** VM's next solution arrives (block `31ec`).
  `tiebreak standdown … winner=6d45..e6e2 own=31ec..8eae` (1 line at
  1225, 15 identical lines at 1226 — see §2 on why it repeats). VM does
  not propose `31ec`; it still prevotes `6d45` (bootstrap's proposal
  arrived in-round both rounds). Tally `{3b98:1365, 6d45:1635}`.
  **These are the clean single-proposer rounds ADR-107 promises — and
  they change nothing**, because the bootstrap's prevote is `3b98`,
  not `6d45`.
- **Round 1227:** bootstrap's `6d45` proposal does not arrive in-round
  (no `proposal recv … round=1227` line; the next proposal-recv lines
  resume at round 1289). VM's engine holds no proposal, so
  `take_prevote` returns `None` and `force_round_end` fires
  `vote timeout=prevote … choice=nil`. Round end:
  `prevote_tally={3b98..f171:1365, nil:1635} polka=none`, then
  `tiebreak void height=380 round=1227 winner=6d45..e6e2
  reason=empty-standdown-round`.
- **Rounds 1228–1239:** freeze gone; VM re-proposes `31ec` every round
  (`propose race … outcome=accepted`) and prevotes it; bootstrap
  prevotes `3b98`. No refreeze fires (no peer candidate is recorded —
  §4). At round 1240 VM's job 5 retires and VM goes back to nil
  prevotes through the end of the file (round 1311).

## 2. Q1 — What does "stand down" actually do?

**Short answer: it suppresses one proposal. It does not cast, change,
or redirect any vote.** The loser's prevote after a stand-down is
whatever its engine happens to hold that round — the winner's block if
the winner's proposal arrived in-round, nil otherwise.

### 2.1 The predicate

`TieBreak::stands_down` (`tiebreak.rs:114–119`) is a pure predicate:

```rust
pub fn stands_down(&self, height: u64, own_hash: Hash) -> bool {
    self.winner_for(height)
        .map_or(false, |winner| winner != own_hash)
}
```

True iff a winner is frozen for this height and it is not this node's
own block hash. Note the comparison is against the node's **currently
pending block hash** — the hash of the solution it is about to propose,
which changes every time the miner solves a new job. A node whose own
block *was* the winner stops standing down the moment its job rotates
to a new block (and vice versa: a node that *was* the winner stands
down as soon as it holds a different block — the freeze winner is a
hash, not an identity).

### 2.2 The call site — inside the propose path only

`Node::act()`, PoW arm (`node.rs:1499–1518`; the surrounding gate is
`node.rs:1417`, `proposed_round != Some(engine.round())`, plus the
ADR-106 jitter gate `node.rs:1467–1485`):

```rust
if self.tiebreak.stands_down(height, own_hash) {
    eprintln!("tiebreak standdown height={height} round={round} winner={} own={}", …);
    self.tiebreak.note_stood_down(height, self.engine.round());
} else {
    self.tiebreak.note_candidate(height, round, own_hash);   // round = propose_round()
    … self.propose_block(block, round) …
}
```

Consequences, each traceable to this block:

1. **No proposal is built, fed to the engine, or broadcast.** The
   `else` branch — the only place the own candidate is recorded and
   `propose_block` is called — is skipped wholesale.
2. **Job and pending solution are KEPT.** Contrast the rejection path
   (`node.rs:1547–1555`): on a rejected own proposal the node sets
   `mining_job = None; pending_solution = None`. The stand-down path
   touches neither. This is why the same `31ec` solution is still
   pending at round 1228 and is proposed immediately after the void.
3. **The stand-down is recorded against the *engine* round**
   (`note_stood_down(height, self.engine.round())`,
   `tiebreak.rs:131–137`), while the log line prints the *propose*
   round (`round = self.propose_round()`, `node.rs:1606–1611`, network
   round = max(engine round, `highest_round_seen`), capped at
   engine+64). The two are equal in the aligned case; they can differ
   by up to 64 when the node lags (ADR-107 known limit (b)).
4. **The check runs on EVERY tick while the conditions hold.**
   `proposed_round` is only set on a successful propose
   (`node.rs:1538`), so a stand-down never sets it, the `act()` gate
   stays open, and every 100 ms tick re-evaluates and re-logs the
   stand-down. That is the 15 identical `tiebreak standdown …
   round=1226` lines and the 21 at round 1227 — log spam, not
   repeated decisions. `note_stood_down` itself is idempotent
   (overwrites `stood_down_round` with the same value).
5. **The check is reachable only when the node HOLDS a pending
   solution and the jitter delay has elapsed.** If the node has no
   solution (rounds 1220–1224), `act()` never reaches the stand-down
   test at all: no `standdown` line is logged, `note_stood_down` is
   never called, and — critically for §3 — the void cannot fire that
   round even though the freeze is active.

### 2.3 The prevote after a stand-down — the exact trace

After the propose block, `act()` unconditionally runs the vote steps
(`node.rs:1560+`):

```rust
if let Some(vote) = self.engine.take_prevote() { out.push(self.emit_vote(vote)); }
if let Some(vote) = self.engine.take_precommit() { out.push(self.emit_vote(vote)); }
```

`take_prevote` (`engine.rs:1278–1305`) returns the result of
`prevote_choice` (`engine.rs:1311–1335`):

- **Not locked:** prevote `self.proposal` (the round's first-seen
  proposal) if one exists; `None` (wait) if none exists.
- **Locked:** prevote the locked hash (or the proposal, only if a
  polka for it exists in a later round — §1.3).
- `take_prevote` returns `None` if the node already prevoted this
  round (`prevoted_round`).

Nothing in this path consults `TieBreak`. The frozen winner is never
an input to the prevote decision. So after a stand-down the loser
prevotes the winner's block **only if the winner's proposal reached its
engine first in that round** (rounds 1225–1226: yes, `vote cast=prevote
… 6d45..e6e2`), and prevotes **nil** if no proposal arrived before the
round timeout (round 1227: `vote timeout=prevote … choice=nil`). The
ADR-107 text ("still prevotes/precommits — so the winner's block gets
its prevote at once", `DECISIONS.md:6623`) is true only conditional on
in-round delivery of the winner's proposal, which the code does not
ensure. There is no "adopt the winner" step in the vote path: the
integration test's name
(`tiebreak_loser_stands_down_and_adopts_winner_block`,
`node.rs:3281–3458`) notwithstanding, what the test actually asserts is
that the loser prevotes the winner's block *after the test hand-delivers
the winner's proposal by direct `handle_inbound` call in the same
round* — delivery is assumed, not produced. The test's peer is silent
(never votes), both nodes are unlocked, and the test asserts the height
does **not** finalize — it cannot distinguish "loser prevotes winner"
from "loser prevotes winner and the height converges".

## 3. Q2 — Why does a stand-down round end with ALL-NIL prevotes?

It ends all-nil for the VM when the winner's proposal does not arrive
in-round. Round 1227, reconstructed from `1311-baseline.log`:

1. The winner is `6d45..e6e2` — **the bootstrap's block, not the VM's**.
   The winner's block can only be (re-)proposed by the bootstrap.
   The VM standing down removes the VM's competing proposal; it does
   nothing to make the winner's proposal arrive.
2. The bootstrap's `6d45` proposal does not arrive at the VM during
   round 1227. There is no `proposal recv … round=1227` line (contrast
   rounds 1225/1226, where one appears at 1241 ms / 447 ms). The next
   `proposal recv` lines resume at round 1289.
3. With no proposal, the VM's engine holds nothing
   (`self.proposal == None` after `advance_round`,
   `engine.rs:1709–1715`). `prevote_choice` returns `None` (not
   locked, no candidate — `engine.rs:1329–1331`). `take_prevote`
   returns `None` on every tick, so no prevote is cast.
4. At the 2 s timeout, `force_round_end` (`node.rs:1654+`) calls
   `prevote_timeout` (`engine.rs:1340–1362`), which casts nil (VM is
   not locked), and the round-end tally is `{3b98..f171:1365,
   nil:1635}` — the bootstrap's locked prevote plus the VM's nil.

**Was the winner's block available to the loser? No — not in round
1227.** The VM does not retain the winner's block anywhere: the engine
holds at most the current round's proposal (`self.proposal`, cleared by
every `advance_round`); `TieBreak` stores only the winner's **hash**
(`tiebreak.rs:89–95`); the node stores finalized blocks only. When
round 1227 began, the VM held no copy of `6d45` (its round-1226
proposal was cleared by `advance_round` at the end of 1226) and no
code path re-supplies it. The loser cannot prevote a block it does not
hold, and `prevote_choice` has no "prevote the frozen winner from
memory" branch. Default-to-nil is therefore the coded behaviour, not an
accident.

**Why did the proposal miss round 1227?** The VM log alone cannot
distinguish the two live possibilities, and this is stated as an open
point, not resolved by guessing:

- (a) **Not sent:** the bootstrap's `6d45` job retired around then.
  The 30 s rejob metronome (§1.2) makes this plausible: `6d45` was
  first proposed ~round 1212, i.e. ~15 rounds (~30 s) before 1227;
  the VM's own job 3 retired on exactly that cadence (round 1209).
  The resumption of `proposal recv` lines at round 1289 (a new block
  after a fresh solve) fits a between-jobs gap.
- (b) **Sent but late:** the bootstrap's proposal arrived after the
  VM's round advanced past 1227 (or after its prevote timeout), in
  which case `on_proposal` rejects it as `WrongRound`
  (`engine.rs:1145–1150`) and the rejection is logged only if
  `rejection_log_due` allows (rate-limited, `node.rs:2112+`) — i.e.
  it would be invisible in this log. Proposal arrival times in this
  file vary from 99 ms to 1841 ms into a 2,000 ms round, so a miss by
  this route is common.

Either way the mechanism is the same: **a single round's delivery miss
is enough to nil the loser's prevote, because the prevote has no memory
of the frozen winner.**

## 4. Q3 — Why does the freeze VOID on an empty round instead of persisting?

### 4.1 The void logic, exactly

`TieBreak::on_round_end` (`tiebreak.rs:144–212`), evaluated only from
`force_round_end` (`node.rs:1684`), PoW mode only:

```rust
let candidates = self.seen.get(&round).map_or(0, |s| s.len());
if let Some(winner) = self.winner {
    if self.stood_down_round == Some(round) && candidates == 0 {
        self.winner = None;
        self.stood_down_round = None;
        return TieBreakEvent::Voided { winner };
    }
    if !polka && candidates >= 2 { /* re-freeze to the live min, or Kept */ }
    return TieBreakEvent::Kept;
}
if !polka && candidates >= 2 { /* freeze the min */ }
TieBreakEvent::Noop
```

The void fires iff **all three** hold at the timeout evaluation of a
round: (i) a winner is frozen, (ii) this node recorded a stand-down in
*this* round (`stood_down_round == Some(round)`), and (iii)
**`candidates == 0`** — the `seen` set for this round is empty. What
`candidates` counts: `note_candidate` calls tagged with this round —
the node's own propose attempts (`node.rs:1520`, tagged with
`propose_round()`) and peer proposals accepted by the engine
(`node.rs:2077`, tagged with `prop.round`) or duplicate-rejected and
re-validated (`node.rs:2106`, tagged with `prop.round`).

In a stand-down round the node itself records **no** own candidate (the
`else` branch is skipped), so `candidates == 0` reduces to "no peer
proposal was recorded for this round". The void's premise, as written in
`tiebreak.rs:173–177` ("the winner's block is gone (job
retired/dropped)"), treats that as proof the winner is dead. But the
code cannot tell *why* nothing was recorded. At least four distinct
events all produce `candidates == 0`:

| Event | Recorded? | Void fires? |
|---|---|---|
| Winner's job retired; winner not proposing at all | no | yes (intended case) |
| Winner's proposal arrives after the round advanced / after the prevote timeout | no (`WrongRound` on arrival; `check_proposal_valid` also fails `round < self.round`, `engine.rs:1242–1247`) | yes (false positive) |
| Winner's proposal arrives but is duplicate-rejected and fails `check_proposal_valid` (e.g. stale round) | no | yes (false positive) |
| Winner's proposal arrives as a gossip duplicate (`mark_seen` drops it, `node.rs:2070`) | no | yes (false positive) |

Round 1227 is case (a) or (b) of §3 — indistinguishable from the VM
log — and the code voids identically for all of them. **One missed
round is enough: there is no grace count, no "winner seen recently"
check, no distinction between "never arrived" and "arrived late".**
The ADR's stated intent ("voided only when a stand-down round ends
with zero candidates", `DECISIONS.md:6623`) matches the code literally;
the mismatch is between the code's *signal* (zero recorded candidates
in one round) and the ADR's *interpretation* of that signal (the
winner's block stopped arriving). Live, a zero-candidate round is a
common delivery miss, not a death certificate.

### 4.2 What is cleared, and what happens next

On void, exactly two fields are cleared: `winner = None` and
`stood_down_round = None` (`tiebreak.rs:178–179`). The `seen` map is
**not** cleared (only pruned by round, `tiebreak.rs:197–203`). The
freeze is gone for the rest of the height unless a later split round
re-freezes it (which needs ≥2 candidates again — §4).

The very next round is normal racing, by construction: at round 1228
`stands_down` is false (no winner), so `act()` takes the propose
branch, notes its own candidate `31ec`, calls `propose_block`
(`node.rs:1534–1545`), and the log shows `propose race … round=1228 …
outcome=accepted` and `vote cast=prevote … 31ec..8eae`. The bootstrap
still prevotes locked `3b98`; the tally splits again; no refreeze
fires in 1228–1239 because no peer candidate is recorded in those
rounds (the bootstrap is between jobs — no `proposal recv` lines until
1289 — so `candidates == 1`). The height is back to the pre-freeze
attractor within one round of the void.

## 5. Q4 — Reconciling "engaged-and-voided" (13:11) vs "not triggering" (13:01)

Both observations are correct; they are different regimes of the same
gating rules. The tie-break engages **only** when, at a timeout round
end, `!polka && seen[engine_round].len() >= 2` (`tiebreak.rs:203–212`),
in PoW mode, evaluated only on the timeout path (`node.rs:1684` —
rounds ending by proposal jump are never evaluated). A candidate lands
in `seen[R]` only through three narrow doors, each with its own failure
mode:

| Door | Code | What can keep it shut |
|---|---|---|
| Own attempt | `note_candidate(height, propose_round(), own_hash)`, `node.rs:1520` | No pending solution (job retired / miner solving) → no attempt, no candidate. `propose_round()` can exceed the engine round by up to 64 (`node.rs:1606–1611`), so the candidate is tagged to a *future* round and is invisible to the current round's evaluation. |
| Peer proposal accepted | `note_candidate(height, prop.round, prop_hash)`, `node.rs:2077` | Proposal never arrives; arrives with `round < engine.round` → `WrongRound` reject, not recorded; arrives after the round advanced → same; dropped as gossip duplicate (`node.rs:2070`). Note the tag is `prop.round`, not the engine round — a proposal that arrives one round late is recorded under the stale round and pruned before it can ever count (`node.rs:1322`). |
| Peer proposal duplicate-rejected + valid | `check_proposal_valid` then `note_candidate`, `node.rs:2095–2110` | `check_proposal_valid` fails (stale round, bad evidence, bad block — `engine.rs:1230–1270`) → not recorded. |

Applied to the three preserved regimes:

**Regime A — freeze engages (1311 log, round 1219).** Both doors open
in the same round: the bootstrap's `6d45` proposal arrives in-round
(649 ms) and is accepted (door 2), and the VM's own attempt for `X`
is tagged to `propose_round() == 1219 == engine round` (door 1; the
VM held a fresh solution that round). `candidates == 2` → freeze,
winner = min(`6d45`, `X`) = `6d45`. This is the *only* freeze in any
preserved log — one round in ~300 round-ends in that file, and zero in
the other three files.

**Regime B — "not triggering" (1306 log, rounds 1066–1077, the 13:01
window).** The tally splits every round (`{3b98:1365, 5a42:1635}`,
polka=none) yet no freeze ever fires, because the VM contributes **zero
own candidates**: it holds no pending solution in those rounds (no
`propose race` lines for `5a42` or anything else; its job is retired /
solving), so door 1 is shut. The peer's `5a42` proposals arrive and are
accepted (door 2 open), but one candidate is not a split:
`candidates == 1` → `Noop` every round. The deeper point: **the tally
split in this window is not a proposal split at all** — the VM is
already prevoting the bootstrap's block. The split is the bootstrap's
locked prevote (§1.3). The tie-break counts *proposals in play*; a
lock-split presents one proposal and two prevote values, so the
tie-break's trigger condition is structurally blind to it. No freeze
*should* fire here under the current rules — and none does.

**Regime C — no refreeze after the void (1311 log, rounds 1228–1239).**
The VM proposes `31ec` every round (door 1 open) but the bootstrap
proposes nothing (between jobs; no `proposal recv` lines until 1289),
so door 2 is shut and `candidates == 1` → `Noop`. When proposals
resume at 1289, the VM's job 5 has just retired (round 1240), so door
1 is shut instead. The two nodes' solution windows are anti-aligned:
each side holds a live solution for ~15 rounds per solve cycle, and
the cycles are phase-shifted, so rounds where *both* doors are open
are rare — one such round (1219) in the whole preserved corpus.

**Can the tie-break stop engaging once voided?** No latch exists: a
void clears the winner but leaves the machine armed — the next
no-polka round with ≥2 candidates re-freezes (`tiebreak.rs:203–212`).
What *looks* like "stopped engaging" is the doors above staying shut
for whole eras (no solution on one side). There is no round-parity or
freeze-count gate.

**Asymmetric knowledge — a further limit on "both nodes agree".**
ADR-107 says "both nodes necessarily know both hashes (they received
each other's proposals — that is the measured wedge signature, 558
unresolved rejections)". Live, that premise is false. A node's own
proposal is broadcast **only if its own engine accepts it first**
(`propose_block`, `node.rs:1613–1643`, returns `None` on rejection and
nothing is broadcast). At round 1219 the VM's attempt for `X` was
rejected locally (its engine already held `6d45`), so `X` was never
broadcast and the bootstrap never learned it. The bootstrap's
candidate set for round 1219 is `{6d45}` alone — it cannot freeze. In
general the first-seen race is decided locally *before* broadcast, so
exactly the loser learns both hashes and only the loser can freeze.
The mechanism can still converge in the unlocked case (the loser
stands down; the winner proposes unaware), but "both nodes agree on
the min-hash winner" does not hold as stated. The 114 freezes in the
ADR-107 verification runs are consistent with this: freezes are a
single-sided event.

## 6. Q5 — Vote accounting: what discards a received vote

`Engine::on_vote_inner` (`engine.rs:1531–1620`), in order:

1. `AlreadyFinalized` — height already finalized.
2. `BadSignature` — signature verification fails (strikes the peer,
   `node.rs:2160+`).
3. `UnknownVoter` — voter not in the validator set.
4. `WrongHeight` — `vote.height != self.height`.
5. **`WrongRound` — `vote.round != self.round`, exact match required**
   (`engine.rs:1557–1562`). No window, no grace. Votes never trigger
   round jumps ("round jumps happen on proposals, not on votes",
   `engine.rs:1520` doc comment).
6. Duplicate (same voter, same vote) → `Duplicate`, not re-counted
   (tally is a per-voter map, `engine.rs:854–870`); conflicting vote
   from the same voter → `DoubleSign`, voter marked equivocated and
   **all its votes excluded from every tally for the height**
   (`engine.rs:1563–1590`).

Measured in the preserved logs (all height 380):

| File | Prevote accepted | Prevote WrongRound | Precommit accepted | Precommit WrongRound | Round ends | Polkas |
|---|---|---|---|---|---|---|
| `1311-baseline.log` | 235 | 67 (22%) | 50 | 232 (82%) | 300 | 0 |
| `1306-post-restart3.log` | 108 | 67 (38%) | 50 | 112 (69%) | — | 0 |
| `1252.log` | — | 104 WrongRound total | — | — | — | 0 |

The pattern is structural, not noise. Precommits are cast at round end
(`force_round_end` → `precommit_timeout`, or `take_precommit` late in
the round), so they almost always arrive after the peer has advanced a
round: 69–82% WrongRound. Prevotes land in-round once the nodes are
phase-locked (22% WrongRound at 13:11) but much worse while catching
up (38% at 13:06). After a VM restart the desync is extreme: the
bootstrap's round counter is in the 700s–800s while the restarted VM's
is at 0–24 (`1252.log`: `vote recv … round=772 … expected=2 got=772`),
so **every** bootstrap vote is discarded until the VM's engine jumps
forward on higher-round proposals (`on_proposal`, `engine.rs:1155–
1180`, `jump_to_round`). The Part E measurement (24–37% WrongRound) is
therefore not only still live — it is the *good* case (phase-locked).
The same disease applies to proposals: a proposal with `round <
self.round` is rejected `WrongRound` (`engine.rs:1145–1150`), which is
why the peer-candidate door (§4) is so often shut.

Two consequences worth stating plainly. First, **a precommit quorum
can essentially never form across the 1-round offset**, even if a
polka formed: the precommits that would complete it are discarded as
WrongRound on arrival. Second, the tally itself is still correct for
votes that do arrive in-round (per-voter map, equivocation exclusion),
so this is a liveness problem, not a counting bug. No vote is ever
double-counted; the failure mode is votes arriving in the wrong round
and being dropped.

## 7. Q6 — Quorum math

`quorum_threshold(total) = floor(2·total/3) + 1` (`lib.rs:162–166`),
the smallest power strictly greater than two-thirds. For total bonded
3,000: `floor(6000/3) + 1 = 2001`. The logs confirm it:
`tally=1365/2001` on every accepted bootstrap prevote. (The Part F
evidence `README.md` says "Quorum … = 2000" — that is off by one; the
code and the live tallies say 2001.)

- VM alone: 1,635 < 2,001. Cannot polka, cannot precommit-quorum.
- Bootstrap alone: 1,365 < 2,001. Cannot polka, cannot
  precommit-quorum.
- Both, same hash: 3,000 ≥ 2,001. Polka + precommit quorum possible.
- Both, different hashes (the live state): max single-hash power
  1,635. Nothing can ever finalize.
- Nil: max 1,635 (VM nil + bootstrap never prevotes nil while locked
  on `3b98`; its nil precommits do not count toward a *prevote*
  polka). A nil polka is also unreachable.

**There is no single-node-vote pattern that can ever finalize height
380.** Finalization requires both nodes prevoting *and* precommitting
the same hash in the same round. Since the bootstrap's prevote is
pinned to `3b98` by its lock (§1.3) and `3b98` is no longer proposed by
anyone, the height cannot finalize under any proposal schedule. This is
a proof from the code + observed lock, not a probabilistic claim.

## 8. Q7 — Candidate fixes (proposals only; nothing implemented)

Ranked by whether they address the *actual* live blocker (the lock),
not just the proximate void. All preserve the ADR-107 guard that only
valid, already-checked block hashes are recorded as candidates; none
revives designated-proposer (still rejected: the outsider chicken-and-
egg vs ADR-064 auto-bonding, small-miner degradation, and a down
designated proposer stalling every round all still apply, and no new
evidence for it appeared).

### Fix 1 (most likely to un-wedge): the locked node re-proposes its locked value

**Mechanism.** Retain the locked *block*, not just its hash: store the
full block in `LockedValue` (`engine.rs:106–113`) — set it in
`take_precommit` when the lock is taken (the proposal is held at that
moment, `engine.rs:1433–1445`) — and, in the PoW arm of `act()`
(`node.rs:1415+`), when the node is locked it proposes its locked block
instead of a freshly mined block. This is Tendermint's standard
locked-proposer rule, which this codebase never implemented for PoW
mode: today any proposer may propose any valid block at any round
(`engine.rs:1134`, PoW arm skips the designated-proposer check) and the
lock only constrains *votes*.

**Why it fixes the observed failure.** It composes with the existing
tie-break instead of replacing it. The bootstrap would re-propose
`3b98` every round; the VM's candidate set becomes `{own, 3b98}` → the
tie-break freezes on `min(3b98, own) = 3b98` (it is the smallest of the
live hashes) → the VM stands down → the next rounds have exactly one
proposal, `3b98` → the VM prevotes `3b98` (its engine holds it
first-seen) and the bootstrap prevotes `3b98` (locked) → polka 3,000 →
both precommit `3b98` → finalize → `advance_height` clears the lock
(`engine.rs:1729+`). The wedge ends because the locked value becomes a
live proposal again, which is the one thing the lock-split needs.

**What could break.** (a) *Retention:* the locked block must be kept
per height (one block, bounded; clear on height advance — the same
lifetime as the lock itself). If the lock is taken but the block is
somehow unavailable (e.g. lock set from a precommit quorum while the
proposal has already been cleared by a round advance — possible, since
`take_precommit` runs after the proposal may have been replaced), the
node must fall back to current behaviour (propose a mined block) and
log that it cannot re-propose; the fix degrades to the status quo, it
does not wedge anything new. (b) *Safety:* the locked value already
had a prevote polka once (that is how the lock formed), so
re-proposing it cannot create a second finalizable value: any *other*
value would need a precommit quorum, which would need the locked node's
precommit, which needs a polka for that value, which needs the locked
node's prevote for it — blocked by the lock rule itself. The safety
argument is the standard Tendermint one. (c) *Liveness cost:* while
locked, the node's fresh mined blocks wait — a few rounds of delay per
height, bounded by finalization of the locked value. (d) *Stale
locks:* if the locked value's polka was a fluke of a Byzantine peer…
with 2 validators and quorum needing both, a polka for the locked value
required this node's own prevote too; in the general n-validator case
the standard rule still applies. No new wire message is needed (the
proposal is an ordinary `WireMessage::Proposal`).

**Why this outranks everything else:** rounds 1225–1226 *prove* that
fixing the proposal side alone is futile — perfect single-proposer
rounds, loser prevoting the winner, tally still split. Any fix that
does not change what the bootstrap *prevotes* cannot finalize height
380. Fix 1 is the only candidate that does.

### Fix 2: harden the void — K consecutive empty stand-down rounds, not one

**Mechanism.** In `TieBreak::on_round_end` (`tiebreak.rs:144–212`),
replace the single-round void trigger with a counter: void only after
`K` (suggested 3) *consecutive* stand-down rounds with zero
candidates; reset the counter on any round with ≥1 candidate (or on
any round the node did not stand down). Keep everything else identical.

**Why it helps.** The live data shows a one-round delivery miss is
common (proposal arrival times spread 99–1841 ms across a 2,000 ms
round; §5 shows 22–38% of prevotes already miss their round). The
freeze at 1219 died on the *first* miss. With K=3 the freeze would
have survived round 1227 and, had the winner's proposal resumed within
~6 s, the stand-down rounds would have continued. Cost of waiting: at
most K−1 extra wasted rounds when the winner really is dead (its job
retired) — ~4–6 s per height, against a wedge that has already lasted
hours.

**What could break / limits.** It does **not** fix the live wedge on
its own: with the lock in place, a persistent freeze still tallies
`{3b98:1365, 6d45:1635}` forever (§6). It must be paired with Fix 1.
Also, the "consecutive" count must be keyed to stand-down rounds only
(rounds where the node held a solution and stood down — §2.2 point 5);
counting rounds where the node held no solution would void freezes
during ordinary miner-idle gaps. And the void path should be kept in
*some* form: without any void, a freeze on a truly retired winner
stands the loser down forever (the winner never re-proposes, the loser
never proposes, the height never advances — the exact freeze the void
was written to prevent). **Answer to the brief's question: no, do not
remove the void path; make it tolerant of single-round misses.**

### Fix 3: loser prevotes the frozen winner from memory

**Mechanism.** Give the engine (or the node's prevote path) access to
the frozen winner: when a winner is frozen, the node is standing down,
and it *holds* the winner's block (retained from the round in which it
was accepted — requires keeping the last accepted proposal per height,
not clearing it in `advance_round`), `prevote_choice`
(`engine.rs:1311–1335`) returns the winner's hash even if no proposal
arrived this round. If the node does *not* hold the block, it still
prevotes nil (it must not prevote a hash it cannot help finalize —
`finalize_by_hash`, `engine.rs:1596+`, needs the proposal; a bare-hash
prevote would set `pending_finality`, `engine.rs:1635+`, and finalize
only when the proposal later arrives, which is sound but needs care).

**Why it helps.** It closes the exact round-1227 hole: the loser's
prevote would have been `6d45` (1635) instead of nil, the tally would
have stayed `{3b98:1365, 6d45:1635}`, and — combined with Fix 2 — the
freeze would have survived the delivery miss. It makes the stand-down
round's vote independent of that round's proposal-delivery luck.

**What could break / limits.** (a) It does not fix the live wedge
alone (same objection as Fix 2: the bootstrap still prevotes `3b98`).
(b) Retaining proposals across rounds changes an invariant the engine
currently relies on (`advance_round` clears the proposal;
`has_proposal` is used for the L5 race line; first-seen is per-round).
The retention must be a *separate* field (e.g. `last_accepted_proposal`
for the frozen winner only), never consulted by `on_proposal`'s
first-seen decision, or the per-round first-seen rule changes with
unpredictable effects. (c) If the retained block is stale (its job
retired, its PoW target superseded — the target is per-height so this
is fine within a height; across heights the freeze is cleared anyway),
prevoting it is harmless: a polka for it still needs the peer's
prevote, and finalization still needs the proposal, which the node
holds. Ranked below Fix 2 because it is more invasive for the same
practical gain once the void is hardened — but it is the *correct*
completion of ADR-107's "the winner's block gets its prevote at once"
claim, which is currently conditional on delivery.

### Fix 4: accept votes (and proposals) from adjacent rounds / re-broadcast on timeout

**Mechanism.** Relax `on_vote_inner`'s exact-round match
(`engine.rs:1557–1562`) to accept votes for `round` or `round−1`
(storing them under their own round for tally purposes), or
re-broadcast each node's votes when its round times out (the
rejected ADR-107 alternative (4)). The same relaxation would be needed
for proposals (`engine.rs:1145–1150`) for the candidate door to benefit.

**Why it is ranked last for this wedge.** It treats the symptom the
Part E investigation already measured (24–37% WrongRound) and it would
raise the in-round acceptance rate — but in the phase-locked window
(1212+) prevotes already mostly land in-round (78% accepted), and
**no** vote-accounting change can fix the lock-split: the bootstrap's
prevote for `3b98` is *accepted* every round (tally `1365/2001`); it
is not being discarded. The votes that matter are all arriving. The
risk is also the highest: the exact-round rule is load-bearing for the
per-round first-seen and double-sign logic (a vote accepted into the
wrong round's tally could manufacture a polka for a round whose
proposal was different). Any relaxation needs a full re-analysis of
`tally`, `has_polka_between`, and equivocation handling, for no gain
on this wedge. Keep as hygiene for a later change, not a fix for this
one.

### Fix 5 (preventive, not curative): don't strand a lock on a lost precommit quorum

**Mechanism.** When a node precommits a value (taking the lock) but no
precommit quorum follows within N rounds, re-broadcast its precommit,
and/or log the lock prominently (height, hash, round, age) every round
so the stranding is visible instead of silent. Alternatively: only take
the lock once a precommit quorum is *observed*, not when merely
precommitting — but that changes the Tendermint lock semantics and
needs a safety proof, so it is listed here as an idea to evaluate, not
a recommendation.

**Why listed.** The lock formed correctly (a polka existed in the
bootstrap's tally) and then stranded because the *precommit* quorum
was lost to WrongRound discards (§5: 69–82% of precommits arrive a
round late). Preventing the stranding would have avoided this wedge
entirely. But it cannot un-wedge height 380 now — the lock already
exists — so it is preventive work for the next launch, subordinate to
Fix 1.

**Ranking summary:** Fix 1 is the only candidate that un-wedges the
live height (it changes what the locked node prevotes, via making its
locked value proposable again). Fixes 2 and 3 are necessary
complements: without them the freeze still dies on the first delivery
miss (Fix 2) and the loser's prevote still depends on that round's
delivery luck (Fix 3). Fix 4 is hygiene with the highest risk and no
effect on this wedge. Fix 5 is prevention for the next launch.

## 9. Where the code contradicts FINDINGS.md / ADR-107

1. **"Both nodes prevote the same block" / "both nodes agree on the
   minimum block hash"** (`FINDINGS.md` §4; `DECISIONS.md:6623`).
   Code: each node freezes the min of *its own* candidate set
   (`tiebreak.rs:144–212`), and the candidate sets are asymmetric by
   construction — a locally-rejected own proposal is never broadcast
   (`node.rs:1613–1643`), so the winner never learns the loser's hash
   (§5). Only the loser can freeze. Worse, agreement on a winner is
   irrelevant when the winner's *prevote* is locked elsewhere (§1.3):
   rounds 1225–1226 are the counterexample, observed live.
2. **"The loser … still prevotes/precommits — so the winner's block
   gets its prevote at once"** (`DECISIONS.md:6623`). Code:
   `prevote_choice` (`engine.rs:1311–1335`) never consults the frozen
   winner; the loser's prevote is the round's first-seen proposal or
   nil. Round 1227 (nil) is the counterexample, observed live.
3. **"The freeze persists until the height finalizes; it is VOIDED
   only when a stand-down round ends with zero candidates (the
   winner's block stopped arriving…)"** (`DECISIONS.md:6623`). The
   code matches literally, but the parenthetical interpretation is
   wrong live: zero recorded candidates in one round also means the
   proposal arrived late, arrived stale-round, or was gossip-deduped
   (§3.1). The void fired on a winner that was alive and re-proposing
   (it had been accepted in rounds 1225–1226 and its proposals resume
   at 1289).
4. **"Both nodes necessarily know both hashes (they received each
   other's proposals — that is the measured wedge signature, 558
   unresolved rejections)"** (`DECISIONS.md:6623`, "Why min-hash").
   The 558 rejections were counted per node from *its own engine
   rejecting its own proposal*; a locally-rejected proposal is never
   broadcast, so the peer never learns that hash. The wedge signature
   does not imply mutual knowledge. The freeze at 1219 (VM-only;
   bootstrap's set was `{6d45}`) is the live counterexample.
5. **"The only remaining failure mode is the winner's block never
   being delivered at all"** (`DECISIONS.md:6623`, "Why this restores
   liveness"). The live failure mode is different and unlisted: the
   winner's block *is* delivered and prevoted by the loser, and the
   height still cannot finalize, because the *winner-side node is
   locked on a third value* and prevotes that instead. The ADR's
   liveness argument assumes the winner prevotes its own block; the
   lock rule (which the ADR explicitly leaves untouched) breaks that
   assumption.
6. **"0 voids in 538 heights" / "Void path never fired live"**
   (`FINDINGS.md` §4.1). True of the verification runs; false of the
   live chain, where the void fired on the first freeze's third
   stand-down round. The verification never exercised the void under a
   lock-split, because the verification runs had no locked node — the
   honest limit stated in FINDINGS ("wedge-regime vote fate is still
   unobserved") now has its first observation, and it contradicts the
   "worst case one wasted round" claim: the void cost the whole freeze
   and the height never recovered.
7. **Minor:** the Part F evidence `README.md` states "Quorum at height
   380 = 2000". The code (`lib.rs:162–166`) and every live tally line
   say **2001**. Off by one; no conclusion changes, but the number in
   the README is wrong.

## 10. What cannot be answered from the code + VM logs (and the experiment that would settle each)

1. **The exact round / circumstances in which the bootstrap locked on
   `3b98`.** No bootstrap-side log is preserved in `evidence/` (only
   VM logs). The lock itself is inferred, not observed: the inference
   (proposes `6d45`/`5a42` while prevoting `3b98`) has exactly one
   code path (`prevote_choice` locked branch, `engine.rs:1311–1325`),
   so the *existence* of the lock is certain; the *acquisition round*
   is not. **Settle by:** a bootstrap-side log (or a 2-node local
   reproduction that forces a transient polka + a lost precommit and
   checks the lock persists — the test would be: A and B prevote V in
   round R; deliver A's precommit to B one round late; assert B is
   locked on V and never prevotes anything else).
2. **Whether the bootstrap's round-1227 proposal was never sent
   (job retired) or sent late (WrongRound on arrival).** The VM log
   cannot distinguish them (rejections are rate-limited).
   **Settle by:** bootstrap-side logging of its propose attempts per
   round (already emitted as `propose race` lines on that side) plus
   its job-retirement lines, correlated by round with the VM log.
3. **Whether the bootstrap's candidate set ever froze.** Same gap —
   no bootstrap log, so its `tiebreak freeze` lines (if any) are
   unknown. The code analysis predicts it never froze (its set is
   `{current block}` alone most rounds), but that is a prediction.
   **Settle by:** the same bootstrap log as (1).
4. **Whether Fix 1 alone (without Fixes 2–3) converges from the live
   state.** The analysis says yes *if* the locked value is
   re-proposed every round and the VM's freeze re-forms — but the
   re-freeze needs a round where both doors are open (§4), and the
   anti-aligned job cycles make such rounds rare. **Settle by:** a
   local 2-node testnet that starts from a locked node (via the
   reproduction in (1)), applies Fix 1, and measures rounds-to-finalize
   over several seeds — including seeds where the winner's proposal
   misses a round, to test whether Fix 2 is also needed.

## Appendix — evidence index

- Freeze/void sequence: `evidence/vm-node-2026-12-03-1311-baseline.log`
  lines 1126 (freeze), 1161–1210 (standdowns 1225–1227), 1211 (void),
  1212–1239 (post-void re-propose of `31ec`); rounds 1212–1219
  proposal-recv + vote-cast interleave at lines 1080–1126; job
  retirements at lines 104, 583, 702, 1063, 1285, 1539.
- No-freeze window: `evidence/vm-node-2026-12-03-1306-post-restart3.log`
  lines 295–375 (rounds 1063–1077, split tallies, no tie-break lines
  anywhere in the file).
- Round desync after restart: `evidence/vm-node-2026-12-03-1252.log`
  (bootstrap rounds 772–824 vs VM rounds 0–24; 104 WrongRound lines).
- Vote tallies: `evidence/vm-node-2026-12-03-1311-baseline.log` — 300
  round-end lines, 0 polkas; 235 accepted / 67 WrongRound prevotes;
  50 accepted / 232 WrongRound precommits.
- Code: `crates/sicash-node/src/tiebreak.rs` (whole file, 354 lines);
  `crates/sicash-node/src/node.rs` — `act()` PoW arm 1415–1560,
  stand-down 1499–1518, `propose_round` 1606–1611, `propose_block`
  1613–1643, `force_round_end` 1654–1712, `handle_inbound` Proposal arm
  2061–2120, run-loop prune 1322, `apply_block_and_advance` clear 1172,
  `MINER_IDLE_REJOB_DELAY` 162, integration test 3281–3458;
  `crates/sicash-consensus/src/engine.rs` — `on_proposal` 1134–1212,
  `check_proposal_valid` 1230–1270, `take_prevote`/`prevote_choice`
  1278–1335, `prevote_timeout` 1340–1362, `take_precommit`
  1433–1470, `precommit_choice` 1484–1492, `on_vote`/`on_vote_inner`
  1520–1620, `finalize_by_hash` 1596–1633, `advance_round` 1709–1715,
  `LockedValue` 106–113; `crates/sicash-consensus/src/lib.rs`
  `quorum_threshold` 162–166.
