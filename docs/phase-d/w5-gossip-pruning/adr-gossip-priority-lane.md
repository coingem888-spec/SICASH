# ADR-100 — Q-15 gossip priority lane (real gossip path)

- Status: Implemented (Phase D, W5). Wire version 3. NOT live: the live
  Part D chain speaks wire version 2 and cannot peer with this build.
- Decides: Q-15 (implementation half). The finality-delay decision is
  a separate pack (another worker) and is NOT decided here.

## Context

ADR-053 established the rule in the consensus simulator: double-sign
evidence (a vote conflicting with a vote from the same voter already
seen) travels on a priority lane — minimal delay, never duplicated —
so every node learns of an equivocation before a quorum can form on
the equivocator's votes, and the ADR-013 exclusion bites. The sim's
`Faults::evidence_priority` models that policy, and the adversarial
sim test (`sim_evidence_priority_gossip_closes_race_under_random_delay`)
shows the race is real without the lane and closed with it.

But the sim's lane was harness fiction: the real gossip path
(`crates/sicash-node/src/node.rs` + `gossip.rs`) had no priority
lane at all. A conflicting vote travelled as an ordinary `Vote`
message, forwarded like any other, and a node that missed the first
vote could not build the evidence from the second vote alone — it
had to wait for the first vote to arrive (or for a proposer to carry
the evidence in a proposal) before it could exclude the equivocator.

## Decision

Evidence is a first-class gossip message, and it travels first.

1. **New wire message `WireMessage::Evidence(DoubleSignEvidence)`
   (tag 0x09).** The bundled pair — both signed votes — is the
   message. It is self-verifying: any node holding it can check both
   signatures and the conflict with no trust in the reporter
   (`verify_double_sign_evidence`). A node that missed the first
   vote records the double-sign the moment the pair arrives, via the
   existing `Engine::record_evidence` — the path the engine's own
   docs anticipated ("a future evidence-gossip message (both votes
   bundled) would use [this]").
2. **One gossip identity per violation.** `GossipId::Evidence` is
   keyed by the violation (`voter, height, round, vote_type`), not
   by either vote's hash. Two nodes bundling the same pair produce
   the same identity, and the seen-set forwards each violation at
   most once per node: the lane never duplicates evidence. (The two
   bare votes keep their own identities and still propagate as
   before — tallying and the engine's own double-sign detection are
   unchanged.)
3. **The gossip layer classifies evidence (`Gossip::classify`).**
   The node remembers the first-seen vote hash per (voter, height,
   round, vote type) — the sim's `seen_votes` harness table, as node
   state — so a bare vote conflicting with one already seen is
   recognised as evidence on arrival. The table is pruned by height
   with `prune_below`, like the seen-set, and cleared with it under
   the 50k cap.
4. **Evidence is forwarded first, in both directions:**
   - On `VoteOutcome::DoubleSign`, the node broadcasts the bundled
     `WireMessage::Evidence` FIRST, then the bare vote as before.
   - On receiving `Evidence`, the node verifies the pair (bad pair
     = misbehavior, one strike, like a bad-signature vote), records
     it in the engine, and forwards it (unless already seen).
     A pair that verifies but is about a future height is NOT
     misbehavior — the sender may simply be ahead — and is still
     forwarded; the engine records only what is about its own
     height or earlier.
   - The run loop drains the inbox into a batch and handles
     evidence first (stable sort, so order within each class is
     kept). `net.broadcast` is synchronous per peer with no
     outbound queue, so in-tick reordering is the whole of the
     "priority" available in the real path; there is no separate
     socket or channel for evidence.
5. **Wire version 2 → 3.** A version-2 node rejects tag 0x09 as an
   unknown tag, so the version is bumped (same lockstep rule as the
   version-2 break): v2 and v3 cannot peer at all.

## Limits (kept, not fixed)

- **Same-batch race.** Classification reads the first-seen table as
  of the start of a tick's batch: a vote conflicting with another
  vote in the SAME batch is not classified as evidence until the
  first vote in the batch has been marked seen. The second vote
  still reaches the engine immediately afterwards in the same tick
  (and the `DoubleSign` outcome broadcasts the bundled pair), but
  the sim's batch pre-scan is not replicated here. The sim test
  shows the cross-step race is closed; the within-tick ordering is
  a best effort.
- **Adversary-controlled delivery.** As ADR-053 already states, no
  gossip priority can help against an adversary that controls
  delivery order — the priority lane assumes the network, not the
  adversary, schedules messages. The adversarial-delay sim test
  demonstrates exactly this limit.
- **No finality delay.** This ADR implements the lane only. Whether
  finalization should additionally wait for evidence (the
  finality-delay question) is a separate decision pack.

## Consequences

- New nodes gossip evidence at most once per violation, with
  minimal delay, and can act on a pair without ever seeing the
  first vote bare.
- Wire break: v3 nodes cannot peer with the live Part D chain
  (v2). This lands with the next genesis / fresh chain, never by
  upgrade — the coordinator decides when.
- `Gossip` grows one bounded table (`seen_votes`, pruned by height).

## Tests

- `sicash-networking --release`: 24 passed (incl. the existing
  Hello/version and TLS gossip tests; no new networking test was
  needed — the round-trip is covered by the node test below).
- `sicash-node --release gossip::`: 6 passed — dedup keeps
  conflicting votes distinct, classification (conflicting vote and
  bundled pair are evidence; same vote / other voter are not),
  violation-key dedup of the bundled pair (including the
  swapped-order pair), prune dropping old vote records.
- `sicash-node --release evidence_message_records_double_sign_without_first_vote`:
  1 passed — a node that never saw the first vote records the
  double-sign from the bundled pair alone; a non-conflicting pair
  records nothing; a duplicate pair still leaves exactly one
  engine entry; the bare votes arriving afterwards resolve to the
  same single entry.
- `sicash-consensus --release evidence_priority`: 2 passed — the
  adversarial sim test still closes under random delay (40 seeds,
  priority on) and still demonstrates the race with the lane off;
  the next-step delivery mechanism test passes. Finished in
  777.69s (the runtime is dominated by per-engine RandomX cache
  init, ~7s CPU each × 320 sim engines under load — a pre-existing
  property of the test, not of this change; the sim code was not
  touched). Two earlier attempts were killed by cell/runtime
  restarts before finishing, with no failure observed.
