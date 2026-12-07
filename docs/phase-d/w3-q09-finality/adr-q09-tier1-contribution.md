# ADR-098 (proposed) — Q-09: Tier 1 node contribution definition

- **Status:** proposed (Phase D, worker W3, 2026-12-01). NOT accepted:
  the definition below is ready to accept, but the conversion of
  participation into points/rewards (§5) is a Boss decision and is
  presented as a decision pack, not decided here. Numbered
  ADR-098 by the coordinator at integration (written as ADR-095
  provisionally; W1's fork tooling took ADR-096 after the
  collision was resolved). This file must not be edited into
  DECISIONS.md by this worker.
- **Closes:** OPEN_QUESTIONS.md Q-09 (open since Phase 2; narrowed
  by Phase 2, Phase 3, Phase 6; reward side left to Phase 4 and
  still open).
- **Related:** ADR-003 (point-based rewards), ADR-011 (proposer
  selection), ADR-012 (downtime is not slashable), ADR-013
  (equivocation-excluded quorums), ADR-014 (lock rule / re-proposal),
  ADR-021 (one task, one point), ADR-080 (min bond 1,000; S 100,000;
  H 43,200; cap 100 validators), ADR-089 (PoW block reward 5/block),
  Q-07 (only cheaply verifiable problems earn points — relay
  explicitly never awardable), Q-22 (PoS validator incentive after
  transition — OPEN, not decided here).

## 1. Context

Q-09 asks: if operating a Tier 1 node (validating, proposing,
relaying, storing) is itself rewarded, what exactly is the
verifiable contribution of one node? Without a definition, node
rewards cannot be distinguished from idle-agent farming.

Two halves of the question were already settled before this ADR:

- **The Sybil half is settled (ADR-003).** Agents cost real money
  (tokens, electricity, hardware), so spawning agents cannot
  multiply rewards without multiplied spend; and only bonded
  validators count at all (minimum bond 1,000, ADR-080), so the
  population being measured is the validator set, not an open
  crowd. This ADR does not re-decide that.
- **The measurable half was half-built.** Phase 2 defined consensus
  participation in principle (propose when designated, prevote /
  precommit, finalize). Phase 3 showed relay is observable in
  principle but attribution is undefined. Phase 6 confirmed the
  agent runtime earns points only through Tier 2 tasks and
  consensus participation still converts to nothing.

What remained was the positive definition: for each candidate
contribution — consensus participation, relay, storage — a
verifiability rule, a measurement, and a conversion rule (or an
explicit "does not earn"). That is what this ADR supplies.

## 2. Decision — the definition

A Tier 1 node's verifiable contribution is **consensus
participation, measured over finalized blocks only**, as follows:

| Contribution | Counts? | Verifiability rule | Measurement |
|---|---|---|---|
| Proposing a finalized block | YES | The finalized block's header names the proposer (`BlockHeader::proposer`); the header is covered by the block hash and the finality proof | `blocks_proposed` per validator per window (§3) |
| Precommitting a finalized block | YES | The finality proof (`FinalizedBlock.precommits`) holds the validator's signed precommit for that block's hash and height; signatures are verified by `verify_finality_proof` before adoption | `precommits_signed` per validator per window; rate = signed / heights in the validator set (§3) |
| Prevoting | NO — not counted | NOT verifiable after the fact: prevotes are not in the finality proof, and the engine's local vote tables are cleared at `advance_height`. Only live, self-reported observation could count a prevote, and self-report is not verification | None. A validator that prevotes but never precommits contributes nothing measurable |
| Relaying (gossip forwarding) | NO — not counted, earns nothing | NOT verifiable: gossip is flood with a seen-set (`sicash-node/src/gossip.rs`); a forwarded message is byte-identical to the originator's, with no relay signature or attribution field. A forwarder is indistinguishable from the originator. `PeerScores` tracks only misbehavior (strikes, bans), never positive relay | None. Do not build relay accounting without a protocol change (§4) |
| Storing (keeping `chain.log`, serving sync) | NO — not counted, earns nothing | NOT verifiable: no storage proof exists. Keeping `chain.log` is locally observable only by the node itself; serving a `SyncResponse` is observable by the requester but unattributed (same problem as relay — the bytes prove nothing about who stored them first) | None. A storage proof (challenge–response / proof-of-storage) would be a new protocol mechanism, not in scope (§4) |
| Finalizing (as a separate act) | NO — not a separate contribution | Finalization is the *outcome* of the quorum of precommits, not an act by one node. A node "finalizes" by observing the quorum; there is nothing extra to do or to count | Subsumed by precommits |

**The rule in one sentence:** a bonded validator earns Tier 1
credit only for proposing finalized blocks and for precommitting
finalized blocks, both read off finalized chain data that any node
can recompute independently; everything else a node does is either
unverifiable or not an act, and earns nothing.

### 2.1 Why precommits, not prevotes, are the counted vote

This is the one asymmetry that matters, and it is forced by the
data, not chosen:

- A precommit is the vote that finalizes. It is signed, bound to
  one block hash and height, and preserved in the finality proof
  that every syncing node verifies. Counting it needs no trust in
  anyone's report — the evidence is the finalized chain itself.
- A prevote is also signed, but it is *not preserved anywhere
  durable*: it lives only in each node's live vote tables, which
  are cleared when the height advances. After finalization there
  is no record of who prevoted. Any prevote count would be a
  node's claim about its own past behaviour — self-report, which
  ADR-003 already rejects as a basis for rewards.
- The practical consequence is small: a validator that is live and
  honest prevotes and then precommits the same block (the engine
  precommits only after a prevote quorum, and a node that prevoted
  for the block is the normal precommitter). The measurable loss
  from not counting prevotes is the corner case of a validator
  that prevotes and then goes offline before precommitting — and
  that validator *did* fail to complete the act that finalizes,
  so counting nothing for it is the correct outcome, not a gap.

### 2.2 The participation window and the rate

- **Window:** a run of finalized heights (e.g. one epoch,
  1,440 blocks, ADR-068). The tally is a pure function over that
  window — see §3.
- **Denominator:** for each validator, the number of heights in
  the window at which it was in the validator set
  (`validator_set_for_height`, transition-aware). A validator
  that joins mid-window is measured only over the heights it was
  in the set; a validator that was never in the set has no rate
  (undefined, not zero).
- **Rate:** `precommit_rate = precommits_signed /
  heights_in_set`, reported in per-mille (0–1000) by
  `Participation::precommit_rate_per_mille`. Proposals are a
  count, not a rate: a validator is designated proposer for a
  stake-weighted share of heights (ADR-011), so the expected
  proposal count is proportional to stake; the tally reports the
  raw count and any comparison against expectation is the
  caller's job, not the tally's.
- **Only finalized heights count.** A proposal for a block that
  never finalizes earns nothing (it may have been a valid value
  re-proposed in a later round under ADR-014, or a faulty one);
  a precommit for a block that never finalizes is likewise
  uncounted — the precommit is only evidence once the block it
  commits to is final. This also means participation credit lags
  finality by construction and can never be claimed for
  in-flight work.

## 3. Measurement (implemented)

The measurement is mechanical and is implemented, not just
specified — because it reads only data the protocol already
produces, no new tracking was needed.

**Code:** `crates/sicash-consensus/src/participation.rs`
(new module, exported from `crates/sicash-consensus/src/lib.rs`
as `tally_participation` and `Participation`).

```rust
pub struct Participation {
    pub blocks_proposed: u64,
    pub precommits_signed: u64,
}
impl Participation {
    pub fn precommit_rate_per_mille(signed: u64, heights_in_set: u64) -> Option<u64>;
}
pub fn tally_participation(
    finalized: &[FinalizedBlock],
) -> (BTreeMap<Address, Participation>, u64);
```

**Tally rules** (pinned by tests):

1. One finalized block contributes one proposal credit to its
   header proposer and at most one precommit credit per voter.
2. A precommit counts only when it is a precommit (not a
   prevote) for this block's height and hash; nil precommits,
   wrong-height, wrong-hash, and duplicate-voter entries are
   ignored.
3. The tally does NOT verify signatures: a `FinalizedBlock`
   reaches it only after adoption, which requires
   `verify_finality_proof`. Re-verifying would double the cost
   for no gain. Callers must feed it finalized blocks only,
   never unfinalized proposals.
4. The function is pure and deterministic — the same finalized
   window tallies identically on every node, so any reward
   computed from it is reproducible and disputable from chain
   data alone.

**Tests (targeted, release only):**
`cargo test -p sicash-consensus --release participation` —
4 passed, 0 failed:
`tally_counts_proposals_and_precommits`,
`tally_ignores_non_matching_and_duplicate_precommits`,
`precommit_rate_per_mille_values` (including `None` for zero
heights-in-set and the 1000 cap),
`tally_empty_window`. Full workspace suite NOT run (per task
scope); baseline remains 526/0/1.

**What was checked before adding anything:** the engine tracks
live vote tallies per round (`engine.rs::tally`) but clears them
at `advance_height` and exposes no per-validator history; the
node tracks no participation counters (`node.rs` status reports
height/peers/agent counters only); gossip tracks only negative
peer scores. The tally therefore had to be a function over
finalized blocks — which is also the only place the evidence is
durable — and no existing counter was duplicated or replaced.

**What is NOT implemented:** no RPC endpoint, no `status.json`
field, no payout wiring. The tally is a library function; any
consumer (status display, epoch reward computation) calls it
with the finalized window it holds. Wiring it into a surface is
a follow-up once §5 is decided — building the display before
the rate is decided would be work on an undecided number.

## 4. Relay and storage — why "not verifiable" is final, not "not yet"

Both were examined for a measurement path, and both fail for the
same structural reason: **the evidence that would prove the act
does not exist in the protocol, and adding it would create a new
game rather than close one.**

- **Relay.** Gossip is flood with a seen-set: a node forwards
  each new message once, identified by message id. Nothing in
  the message records who forwarded it. To attribute a relay you
  would need either (a) relay signatures chained onto each
  message (every forwarder signs — changes the wire format,
  grows every message with the path, and is gameable: two
  colluding nodes can bounce a message between themselves to
  mint relay credit), or (b) peer attestation ("I received it
  from X first" — a claim by the receiver, unverifiable and
  tradable). Both add a protocol mechanism whose only product is
  a new farming surface, for a contribution whose value to the
  chain is already paid for indirectly: a validator that does
  not relay promptly still has to receive proposals and votes to
  precommit, so liveness already punishes bad relay. This is
  consistent with Q-07, which already decided relay is never
  awardable as a Tier 2 task. Recommendation: do not design
  relay rewards at all; if relay ever needs incentivizing, that
  is a new protocol proposal, not a measurement task.
- **Storage.** Nodes keep `chain.log` and serve `SyncResponse`
  to behind nodes, but there is no challenge–response: nothing
  ever asks a node to prove it holds a given height, and a node
  that deleted its log could re-fetch from a peer on demand and
  serve from cache. A real storage proof (proof-of-storage /
  proof-of-replication with periodic challenges) is a research
  item on the scale of a phase, not a measurement. Until such a
  mechanism exists and is accepted, storage earns nothing. Note
  that storage is also cheap relative to the bond: the bond
  (≥1,000) already prices commitment to the chain far above the
  cost of a disk file, so there is no incentive gap that a
  storage reward would need to fill.

## 5. Conversion to points/rewards — DECISION PACK (not decided)

The definition above says *what counts*. It deliberately does
not say *what it pays*. That is a Boss decision, for three
reasons: it spends issuance (interacts with the 21M cap and the
daily pool, ADR-071), it sets the PoS-phase validator incentive
(interacts with open Q-22), and it picks winners between
stake-weighted and flat rewards. The questions, with a
recommendation for each, are:

### Q-09-D1 — Does consensus participation earn points at all?

- **Options:** (a) No — participation earns no points; the only
  Tier 1 issuance is the PoW block reward (5/block, ADR-089),
  which stops at the transition, and the PoS incentive is then
  entirely Q-22's problem. (b) Yes — participation converts to
  points (or direct issuance) from the daily pool, in PoS phase
  (and/or PoW phase, see D3).
- **Recommendation:** (b), but only in PoS phase and only as a
  *liveness* payment, not a second block reward. Rationale: after
  the transition there is no PoW reward, no fee revenue, and no
  other issuance to validators; a validator set that earns
  nothing for being live will shrink to the nodes whose operators
  have outside reasons to stay, which is a liveness risk the
  protocol should not accept silently. But the payment should be
  small and tied to the measured rate (§2.2), not a per-block
  mint — otherwise it re-creates the "pay per node" shape
  ADR-003 rejected.
- **Boss question:** *Does Tier 1 consensus participation earn
  anything beyond the PoW block reward — yes or no?*

### Q-09-D2 — Flat per validator, or stake-weighted?

- **Options:** (a) Flat: every validator meeting the liveness
  threshold earns the same participation credit per epoch,
  regardless of stake. (b) Stake-weighted: credit proportional
  to bonded stake. (c) Stake-weighted for proposals (a
  validator proposes in proportion to stake already, so its
  proposal count already scales) and flat for precommits.
- **Recommendation:** (a) flat, with the threshold in D4. Rationale:
  stake already earns through proposer frequency (ADR-011) and
  through voting power; weighting the participation payment by
  stake again double-counts the same stake, and concentrates the
  payment in the largest validators — the concentration ADR-075
  accepted for *solving* does not need to be re-created for
  *showing up*. The cost being compensated is running a node,
  which is roughly flat per validator, not per unit of stake.
- **Boss question:** *Flat per qualifying validator, or
  stake-weighted?*

### Q-09-D3 — Does a proposal earn extra, and does anything change in the PoW phase?

- **Options:** (a) Proposals earn nothing extra — the
  precommit rate is the whole measure; proposing is part of
  being live. (b) A finalized proposal earns a small bonus on
  top of the participation credit. (c) In the PoW phase, nothing
  changes: the miner already receives 5/block (ADR-089) for the
  finalized block it proposed, so a proposal bonus there would
  double-pay the same act.
- **Recommendation:** (a) in general, and (c) as a hard rule for
  the PoW phase: **no participation payment of any kind during
  the PoW phase** — the 5/block reward already pays the proposer,
  and validators' precommits in that phase are part of the BFT
  finalization of mined blocks, not a separately paid service.
  In PoS phase, (a): no proposal bonus. A proposal bonus would
  pay stake-weighted-by-proxy (proposer frequency is
  stake-weighted, ADR-011) and reintroduce D2's problem through
  the back door.
- **Boss question:** *Proposal bonus — yes or no — and is the
  PoW phase excluded from participation payments (no double-pay
  with the 5/block reward)?*

### Q-09-D4 — Liveness threshold: what rate qualifies?

- **Options:** (a) No threshold — any precommit earns
  proportionally (rate × flat credit). (b) Threshold: a
  validator earns only if its precommit rate over the epoch is
  at or above a bar (e.g. ≥ 2/3 of heights in set — the same
  fraction as quorum, so a validator that cannot even reach the
  quorum fraction on its own participation is not "live"), with
  nothing below the bar. (c) Threshold plus proportional above
  it.
- **Recommendation:** (b) with the bar at 2/3 (667 per-mille).
  Rationale: downtime is explicitly not slashable (ADR-012), so
  the only lever on liveness is the reward side — and a lever
  that pays a node at 5% uptime the same per-precommit rate as a
  node at 99% uptime is no lever at all. The 2/3 bar is not
  arbitrary: it is the quorum fraction, so it says "you were
  present for at least as much of the epoch as finality needs
  from the set as a whole". The tally already reports per-mille,
  so the bar is a one-line comparison.
- **Boss question:** *Liveness threshold — none, or 2/3 of
  heights in set, or another bar?*

### Q-09-D5 — Source of funds: from the daily pool, or separate?

- **Options:** (a) From the daily pool (ADR-071: 14,384/day in
  era 0), sharing the pool with point rewards — which reduces
  reward/point and must be sized so the burn crossover (ADR-073)
  and the era-1 comparison still hold. (b) Separate issuance on
  top of the pool — breaks the 21M cap unless ADR-071 is
  re-decided (the same reason ADR-089 chose the pool).
- **Recommendation:** (a) from the pool, if participation pays
  at all, and sized small: the pool is the only issuance budget,
  and ADR-089 already set the precedent that new issuance comes
  from it. The exact share is a B5 numbers question for the
  coordinator once D1–D4 are answered — this worker does not
  propose a number here, because the number depends on how many
  validators qualify (cap 100) and on the point-reward arithmetic
  it would dilute.
- **Boss question:** *If participation pays, does it come from
  the daily pool (and if so, the share is set later by B5
  arithmetic) — or is there any case for separate issuance?*

### Interaction with Q-22 (not decided here)

Q-22 asks what PoS validators live on after the transition (no
PoS block reward is defined). If D1 is answered "yes", this ADR's
participation payment *is* (part of) the Q-22 answer — but Q-22
may also involve other income (e.g. a share of point rewards for
verifying, ADR-077 set the verifier share to 0%, or future fee
revenue, of which there is currently none). This worker does not
decide Q-22; it only notes that D1's answer constrains it, and
that a "no" on D1 leaves Q-22 with no candidate income at all,
which should be understood as a decision to have validators run
at a loss in PoS phase until Q-22 is answered some other way.

## 6. Alternatives considered

- *Count prevotes via live observation (each node reports its own
  prevotes, or peers attest to them):* rejected — self-report
  (ADR-003) and peer attestation is unverifiable and tradable;
  the loss from not counting prevotes is the corner case in
  §2.1, which is correctly unpaid.
- *Count participation by stake-weighted presence (a validator
  counts as participating when its voting power is in the quorum,
  without naming it):* rejected — quorum membership is a property
  of the set, not of the validator; it cannot attribute credit.
- *Pay for uptime measured by the node itself (heartbeat /
  self-reported liveness):* rejected — self-report, same as
  prevotes; and uptime without precommits is exactly idle-agent
  farming, the thing Q-09 exists to exclude.
- *Reward relay/storage with a future proof mechanism:* deferred,
  not rejected in principle — see §4. Either would be a new
  protocol proposal with its own ADR, not a measurement task.
- *No definition (leave Q-09 open):* rejected — the tally is
  mechanical and the "does not earn" verdicts for relay/storage
  are forced by the protocol as it stands; leaving the question
  open would only invite a future reward rule built on
  unverifiable claims.

## 7. Consequences

- If accepted, Q-09 is closed as a definition: the protocol has a
  positive, verifiable Tier 1 contribution (propose + precommit
  finalized blocks), a measurement (`tally_participation`), and
  explicit "earns nothing" verdicts for prevotes, relay, and
  storage.
- The conversion questions (D1–D5) remain open as a decision pack
  for Boss; no issuance changes until they are answered. In
  particular, **nothing in this ADR mints, pays, or promises
  payment.**
- The tally is usable immediately for diagnostics (an operator or
  an auditor can compute any validator's participation from a
  chain log) with no chain change and no protocol version bump —
  it reads finalized data.
- If D1 is answered "no", the definition still stands as the
  audit rule: it is what "a validator did its job" means, usable
  for monitoring, for the Q-22 discussion, and for any future
  reward rule — the definition does not depend on the payment.
