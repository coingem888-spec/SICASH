# Decision pack — Q-15 finality delay (Phase D, worker W3, 2026-12-01)

- **Status:** decision pack only. NOT a decision, NOT implemented.
  This document designs the option ADR-053 left open; it decides
  nothing. The finality delay itself, and the synchrony assumption
  it needs, are Boss-level protocol decisions.
- **Question:** OPEN_QUESTIONS.md Q-15 — the limits of
  equivocation-excluded quorums in asynchronous networks.
  ADR-053 (Phase 10, 2026-11-28) decided Q-15 "as far as it can be
  decided" and left the finality delay as an open follow-up with a
  sketch. This pack turns that sketch into a design with options,
  costs, and a recommendation.
- **Read first:** ADR-053 (DECISIONS.md), Q-15 (OPEN_QUESTIONS.md),
  SECURITY_MODEL.md assumptions 1–4, PROTOCOL_SPEC.md §7
  (consensus / finality proofs), `sicash-node/src/rpc.rs`
  (`node_status`), ADR-055 (bridge light client).

## 1. The problem, restated in one paragraph

ADR-013 excludes an equivocating validator's votes from quorum
counts from the moment the evidence is observed. ADR-053
demonstrated the limit: in a truly asynchronous network a node
can act on a precommit quorum *before* the equivocation evidence
reaches it — the adversarial sim test delays the conflicting vote
10 steps to one victim, which finalizes on the equivocator's
quorum with an empty evidence log, while the other honest nodes
stall; and the late vote can never teach it, because its vote
tables cleared at `advance_height`. No local rule can close this
under full asynchrony: a node cannot distinguish "the evidence
does not exist" from "the evidence is delayed" (the standard BFT
bound). Two contained hardenings are implemented (evidence-priority
gossip in the sim, batch pre-scan in the engine) and close the
races winnable by ordinary reordering. The finality delay is the
only mechanism in the family that addresses the *cross-step* race —
and it does so by changing the assumption, not by removing it.

## 2. What a finality delay is (the design)

On observing a precommit quorum for a block, the node does NOT
treat the block as final yet. Instead:

1. The block becomes **candidate-final** (also called
   observed-final): the quorum was seen, the block is the
   node's head, and the chain may build on it.
2. A timer **K** starts. The block becomes **settled** (final)
   only if no equivocation evidence against a member of its
   finality-proof quorum arrives within K.
3. If evidence arrives inside the window, the node re-tallies
   the quorum without the equivocator: if the quorum survives
   (>2/3 without the equivocator), the block settles as before;
   if it does not survive, the block is **un-finalized** — the
   node must revert what it did on the strength of that block
   and re-run consensus at that height.

The delay helps only against evidence delayed by *less* than K.
That sentence is the whole design constraint: **K must exceed the
evidence-propagation bound Δ** (the worst-case time for a
double-sign evidence to reach every honest node), and Δ must
itself be justified. Under unbounded adversarial delay no finite
K closes the gap — the adversary just delays past K. So adopting
a delay means adopting a **partial-synchrony assumption** the
protocol currently does not make: after some (unknown) global
stabilization time, all honest messages arrive within Δ. That is
a new SECURITY_MODEL assumption (a fifth one), and it changes
what the protocol promises — it is not a tuning parameter.

### 2.1 What Δ is, and what we know about it today

Δ = gossip diameter × per-hop delay, under the assumed network
model — i.e. the worst case over honest nodes of (hops from the
evidence's origin × worst per-hop latency including processing
and retransmission).

What the codebase actually gives us for grounding Δ:

- **Validator set size:** cap 100 (ADR-080). A 100-node flood
  network has a small diameter (a handful of hops even with a
  sparse peering degree), so the *hop count* side is bounded and
  small. The unknown side is per-hop delay.
- **Current timing constants are local, not network bounds:**
  node main-loop tick 100 ms, round timeout 2 s
  (`sicash-node/src/node.rs`: "ticks faster and the network is
  localhost, so 2 s is ample"). Both are node-local policy for a
  test setup, not measurements of internet propagation, and
  neither can be cited as Δ. There is no measured per-hop delay
  anywhere in the repo.
- **Gossip today has no priority lane** in the real node
  (`sicash-node/src/gossip.rs` is flood with a seen-set;
  conflicting votes have different gossip IDs so the second vote
  is always forwarded, but with no priority). The priority lane
  exists only in the sim harness (ADR-053 Mechanism 1). So even
  the *mechanism* that would make Δ small and predictable —
  evidence delivered first — is not wired into production gossip.
  Any Δ claimed today would be a guess about an unmeasured
  network running unprioritized gossip.
- **Block target is 60 s** (ADR-062). This matters for the
  choice of K's units (§2.2): a delay measured in blocks is
  coarse (one block ≈ 60 s), while a delay measured in seconds
  is independent of block production.

**Conclusion on Δ:** no value of Δ can be justified from the
repo today. A defensible Δ needs (a) the evidence-priority lane
in real gossip (ADR-053 follow-up), (b) evidence as a
first-class gossip message (ADR-053 follow-up — so a late node
can learn from the bundled pair, not from a single vote that
matches nothing after `advance_height`), and (c) measurements
of propagation time across the real testnet across a
representative validator set. Until (a)–(c) exist, any K is a
number picked blind: if K < actual Δ it is useless (the race it
was bought to close still fires); if K >> actual Δ it is a pure
latency tax on every block.

### 2.2 K: the units, and candidate values

K can be expressed in three units. They are not equivalent:

| Units | Form | Notes |
|---|---|---|
| Wall-clock seconds | Settle a candidate-final block K seconds after the quorum was observed | Independent of block production; the natural unit if Δ is a propagation time. Needs a local clock for the timer only (not consensus — the timer is node-local policy, like the round timeout; two nodes may settle the same block seconds apart, which is fine because settlement is a local decision about a quorum already agreed) |
| Blocks (confirmations) | Settle a block once d further blocks have finalized on top of it | Couples settlement latency to block production (~60 s/block, so d=1 ≈ 60 s minimum). Fails open when the chain stalls: during a stall no block ever settles, even though evidence has had ample time to arrive. Also conflates "more blocks" with "more time" — a fast burst of blocks settles quickly even if evidence is still in flight |
| Sim steps | K steps of the sim harness | Only meaningful in the harness. Not a production unit. ADR-053's sketch says "K steps" because it was written in the sim's terms; a production design must pick seconds or blocks |

Candidate magnitudes, for orientation only (none is justified
yet — see §2.1):

- **K = 5 s:** of the order of the sim's demonstrated race
  (evidence delayed 10 steps; a sim step is not a second, so
  this is not a conversion, only a scale hint). Would close
  races where evidence is seconds late. Cheap. Almost certainly
  below real-world adversarial Δ.
- **K = 30–60 s:** about one block time. Evidence that is a
  whole block late still arrives inside the window. Costs one
  block of settlement latency on every block.
- **K = 5 min (5 blocks):** generous against ordinary network
  trouble; costs 5 minutes of settlement latency everywhere,
  always, for a race that requires an active adversary sustaining
  a multi-step delay.

The honest statement is: **the right K is "Δ plus margin", and
Δ is unmeasured, so no candidate above is a recommendation —
they are the price tags Boss would be choosing between once Δ
is measured.**

### 2.3 What "final" means under a delay (the semantics change)

Today "final" has one meaning: a precommit quorum was observed,
the block is applied, and everything downstream treats it as
irreversible — the state is applied (`State::apply_block`), the
mempool prunes its transactions, `node_status` reports the
height, the bridge light client (ADR-055) verifies the finality
proof, and Tier 2 claims settle against finalized heights
(`DisputeWindowClosed`, epochs later). A delay splits this into
two tiers, and every consumer must be assigned to one of them:

- **Candidate-final (quorum observed, inside K):** the block is
  the node's head; the chain builds on it; the node applies its
  state and gossips it — otherwise the chain stalls for K on
  every block, which would cut throughput to one block per K and
  break the 60 s target. But anything built on it is provisional.
- **Settled (quorum observed + K elapsed + no counter-evidence):**
  the block is irreversible as far as this node knows; this is
  the tier that downstream consumers should treat as today's
  "final".

The hard part is the third case — **evidence arrives inside K
and the quorum does not survive**:

- The node must **un-finalize**: revert the state applied from
  that block (and any blocks built on top of it in the meantime),
  re-add its transactions to the mempool, and re-run consensus
  at that height. The engine currently has no rollback path:
  `State::apply_block` is one-way, and `advance_height` clears
  the vote tables. A rollback needs either state snapshots per
  candidate-final block (disk + complexity) or re-execution from
  the last settled height (time + complexity). Either is a
  substantial engine change, not a timer.
- Alternatively the node could **refuse to build on
  candidate-final blocks** and wait out K before applying —
  which avoids rollback entirely but stalls the chain: one block
  per K, i.e. with K = 60 s the chain runs at half speed or
  worse, and with K = 5 min it crawls. This is the "delay as
  stall" variant and it is strictly worse than the rollback
  variant on liveness.
- A middle path — build on candidate-final blocks but **do not
  apply state or prune the mempool until settlement** — keeps
  liveness while bounding the rollback to the state application,
  but still needs the revert path for the applied state, and
  leaves the node with two chain tips (the applied settled tip
  and the unapplied candidate tip) to maintain.

There is no free variant. Any delay design must pick one of
these and pay for it in code.

### 2.4 Client impact

| Consumer | Today (one-tier final) | Under a delay (two-tier final) |
|---|---|---|
| `node_status` / RPC | Reports the finalized height | Must report two heights (candidate tip + settled tip) and the pending count; clients that read one number will misread finality unless updated |
| Bridge light client (ADR-055) | Verifies a finality proof and trusts the block | Must decide which tier it verifies: verifying candidate-final proofs reintroduces the race on the bridge; verifying only settled proofs delays bridging by K. The bridge is the highest-value consumer of finality — this choice matters most there |
| Mempool | Prunes a block's transactions when it finalizes | Must defer pruning to settlement (else a reverted block's transactions are lost from the pool) or re-add on revert |
| Tier 2 point settlement | Claims settle epochs after finality (`DisputeWindowClosed`) | Unaffected in practice: the dispute window is days; a K of minutes is noise inside it. The delay does not change any payout timing |
| Exchanges / wallets / explorers | One confirmation notion: finalized | Need a defined confirmation language: "observed (n confirmations)" vs "settled". A client that treats candidate-final as final has bought nothing — the delay only protects clients that wait for settled |
| Node operators | A node that finalizes early is "done" | A node must keep candidate-final blocks and their evidence watch open for K, and be prepared to revert; operational tooling must show pending-finality state and reverts, or operators will misread a revert as a bug |

The key client point: **a delay protects only the clients that
wait for it.** If the RPC, the bridge, and the explorers all keep
treating candidate-final as final (because it is simpler, or
because no one updated them), the delay is dead code that slows
nothing and protects no one. The design must include the client
migration, not just the timer.

## 3. Alternatives

### A. No delay (status quo — ADR-053 as it stands)

Keep one-tier finality: a precommit quorum observed means final.
Rely on the two implemented hardenings (evidence-priority gossip
in the sim, batch pre-scan in the engine) plus the <1/3 Byzantine
assumption (SECURITY_MODEL.md assumption 2). The cross-step race
remains possible in principle, exactly as ADR-053 demonstrated,
and the protocol makes no claim beyond the assumption.

- Cost: zero. No code, no latency, no semantics change.
- Residual risk: an adversary that can sustain a multi-step delay
  of evidence to a victim (>1/3 Byzantine voting power overall)
  can still get the victim to finalize on the equivocator's
  quorum. Note the precondition: this needs >1/3 Byzantine power
  — inside the assumption, the race is already closed by the
  hardenings under ordinary reordering.
- Honest framing: this is not "ignoring the problem" — it is the
  position that the assumption is the guarantee, and the
  hardenings are defense-in-depth within it.

### B. Finality delay (this pack's design, §2)

Adopt the partial-synchrony assumption (Δ), implement the
candidate-final → settled two-tier state with a K > Δ, and
implement the revert path (or the stall variant) plus the client
migration in §2.4.

- Cost: the largest of any option here — a new security
  assumption, engine rollback or stall logic, gossip priority
  lane + evidence-as-gossip as prerequisites, Δ measurement, RPC
  and bridge changes, and a client migration.
- Gain: closes the cross-step race for evidence delayed by less
  than K — i.e. upgrades the guarantee from "safe under
  <1/3 Byzantine + asynchrony" to "safe under <1/3 Byzantine +
  evidence arrives within Δ", for the window K covers.
- Limit (must be stated wherever B is adopted): under unbounded
  adversarial delay no finite K closes the gap. B does not remove
  the assumption; it trades one assumption for a stronger one.

### C. Harden the evidence path first, measure, then decide (prerequisites without the delay)

Implement the two ADR-053 follow-ups that are *not* the delay —
evidence as a first-class gossip message (both votes bundled, so
a late node can learn from the pair after `advance_height`) and
the priority lane in real gossip (`sicash-node/src/gossip.rs`) —
then measure evidence propagation time on the live testnet, and
only then decide between A and B with a measured Δ in hand.

- Cost: two contained mechanisms, no semantics change, no new
  assumption. The evidence-gossip message also fixes the
  second consequence ADR-053 demonstrated (the victim never
  learns from a single late vote) even without any delay.
- Gain: shrinks the winnable window further (evidence arrives
  faster and to nodes that already advanced), and produces the
  measurement B needs. If measurement shows Δ is small and
  stable, B becomes cheap to justify; if Δ is large or
  unstable, B is shown to be a bad buy before anything is spent
  on it.
- This is the only option that produces information instead of
  consuming a decision.

### D. Stronger finality machinery (finality gadget / checkpointing / accountable safety)

Replace or augment the quorum rule with a finality gadget
(e.g. Casper-style checkpoints, or accountable-safety
constructions where a safety violation produces slashable proof
against >1/3 of stake after the fact). These do not prevent the
victim from finalizing early either — they make the violation
*attributable and punishable afterwards* rather than
preventable — and they are a protocol redesign on the scale of a
phase, not a hardening.

- Not recommended for Phase D. Listed so the choice is seen as
  considered, not missed. If the program ever wants safety
  *beyond* <1/3 Byzantine, this is the direction to research —
  but it answers a different question from the one Q-15 asks
  (it answers "who pays after a violation" rather than "how do
  we stop the victim finalizing").

## 4. Recommendation

**Adopt C now; decide between A and B later, with data.**

1. **Do not adopt a finality delay now.** There is no justified
   Δ, the priority lane is not in production gossip, evidence is
   not a first-class gossip message, and the revert-or-stall
   implementation is the largest change in this pack for a race
   that requires >1/3 Byzantine power plus a sustained
   adversarial delay. Picking K blind would be either useless or
   a latency tax, and adopting the partial-synchrony assumption
   without measurements changes the protocol's promise on a
   guess.
2. **Do C as the next step:** wire the evidence-priority lane
   into real gossip, bundle double-sign evidence as a
   first-class gossip message, and measure evidence propagation
   on the Part D testnet (time from the second conflicting vote
   being observed anywhere to it being observed everywhere, over
   the real validator set). This closes the "victim never learns"
   consequence, shrinks the race window, and yields Δ.
3. **Revisit B when the measurement exists.** If Δ is small and
   stable (e.g. seconds across the validator set), a wall-clock
   K = Δ + margin (suggest starting from K ≈ 2Δ, bounded below
   by one block time so the timer is never finer than the
   chain's own cadence) becomes a defensible, cheap design — and
   the revert-path cost is the only remaining argument. If Δ is
   large or unstable, B should be rejected on evidence and A
   stands as the honest position.
4. **If B is ever adopted, adopt it as a package:** the Δ
   assumption written into SECURITY_MODEL.md as assumption 5,
   the two-tier finality semantics (§2.3) with the revert path
   (not the stall variant — stalling the chain for K per block
   is a liveness cost paid on every block for a race that needs
   an active adversary), the RPC two-height reporting, and the
   bridge's settled-only verification. Adopting the timer without
   the client migration protects no one (§2.4).

## 5. What needs a Boss decision (exact questions)

This pack does not answer these; it frames them so Boss can
answer with the costs visible.

- **Q-15-D1 — Do we adopt a partial-synchrony assumption at
  all?** *Should the protocol promise that equivocation evidence
  reaches every honest node within some bound Δ (a new
  SECURITY_MODEL assumption), or do we stay fully asynchronous
  and keep the <1/3 Byzantine assumption as the only guarantee?
  This is a change to what the protocol claims, not a tuning
  choice — yes/no.*
- **Q-15-D2 — Do we do C (evidence path + measurement) next?**
  *Wire the evidence-priority lane into real gossip, bundle
  double-sign evidence as a first-class gossip message, and
  measure evidence propagation on the testnet — yes/no? (This
  worker recommends yes. It is the only option that produces the
  information the delay decision needs, and it fixes the
  "victim never learns" consequence on its own.)*
- **Q-15-D3 — If a delay is ever adopted, which variant?**
  *Wall-clock K seconds with a revert path (recommended if B is
  adopted), or block-depth settlement, or stall-until-settled?
  And which tier do the bridge and the RPC treat as "final"
  — settled only, or candidate-final with a warning?*
- **Q-15-D4 — If a delay is adopted, what K?** *Not answerable
  until Δ is measured (D2). Any number given now is a guess;
  the pack's standing position is K = Δ + margin once Δ exists,
  starting from K ≈ 2Δ with a floor of one block time.*

## 6. Consequences if the delay is adopted (for the record)

- SECURITY_MODEL.md gains assumption 5 (partial synchrony for
  evidence propagation: after GST, evidence arrives within Δ),
  and the <1/3 assumption stays — the delay does not remove it.
- PROTOCOL_SPEC.md §7 gains two-tier finality: candidate-final
  and settled, with the re-tally rule and the revert semantics.
- The engine gains a pending-finality state and a revert path
  (or the chain accepts stall-until-settled liveness cost).
- `node_status` reports settled height and candidate tip
  separately; the bridge verifies settled proofs only.
- A protocol version bump is required (B3, ADR-056): the wire
  format gains the evidence gossip message (if C is done first)
  and clients change what they treat as final — this is not a
  compatible change to slip into a running chain.
- No change to Tier 2 payouts, the daily pool, or the burn: the
  dispute window is days, so a minutes-scale K is invisible to
  settlement timing.
