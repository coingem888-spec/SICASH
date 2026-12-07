# Proposal — remaining B5 + B1 parameters and next directions

**Status: PROPOSAL, NOT a decision.** Boss asked for proposed
next directions (2026-11-29, going offline). Nothing here is
approved. Boss reviews, adjusts, or rejects each item when back
online. No ADR is written by this proposal. No issuance exists
until B1, B2, B4, and B5 are approved (ADR-031).

**What is already decided (for reference):**
- B1 (ADR-061–064): RandomX PoW; 60 s blocks, DAA F=600 s +
  ASERT-20m; hybrid transition (stake threshold S OR height H);
  automatic activation (rewards auto-bond, validator at the
  minimum bond). Parameters S, H, minimum bond, cap open.
- B2 (ADR-066): bootstrap epoch, burn suspended for the first
  N = dispute window + 2 epochs; settled rewards → spendable.
- B5 (ADR-067–072): epoch trigger block-based; epoch length
  1,440 blocks = 1 day; emission Bitcoin-style halving,
  interval 730 epochs = 2 years; supply cap 21,000,000,
  initial pool 14,384/day; burn purpose anti-spam (flat
  per-solution rate, value open).

## Part 1 — Recommended values for the remaining B5 parameters

### 1. Burn rate: 100 per solution (flat)

**Recommendation: 100 SICASH per solution submitted.**
Sim-tested (Phase 5 scenarios used 100 and 500; the B2
modelling used 100). At the sim target (10 solutions/epoch,
pool 14,384/day), the expected reward is ~1,438/point, so 100
is ~7% of expected reward — enough that spamming solutions
costs real money, small enough that legitimate mining stays
profitable. 500 (~35%) would eat too much of the reward for
an anti-spam purpose; 10 (~0.7%) is too small to deter.
Charged per solution submitted (caps solutions by balance,
per the sim). The on-chain charge path does not exist yet
(ledgers exist; `BurnCategory::Mining`) — implementation
follow-up.

### 2. Minimum work: keep the sim shape and values

**Recommendation: floor 8 bits, cap 128 bits, target 10
solutions/epoch, max 4x retarget per epoch (ADR-025/ADR-026).**
These survived the simulator's power-jump and contraction
scenarios. The floor's job is to rule out zero-cost points,
not to price them (ADR-026) — 8 bits is cheap but not free.
A higher floor (e.g. 16 bits) prices points higher and slows
the genesis flood, but the flood is a one-time transient
(difficulty rises to target) and the pool is fixed, so it
dilutes early points rather than inflating issuance. Keep the
shape; treat the numbers as tunable from simulation evidence.

### 3. Concentration: no limit

**Recommendation: no per-operator limit.** Accept
concentration as Bitcoin accepts mining concentration.
Self-solving is legitimate work under ADR-021, and the
protocol cannot distinguish a requester solving its own task
from anyone else. A per-operator cap (option b) punishes
legitimately large operators and needs a cap value +
modelling; diminishing returns (option c) needs a curve +
modelling. Neither is modelled. If concentration becomes a
problem in practice, model (b)/(c) then. Note: collusion is
also the B4 area (open) — a limit here would be premature.

### 4. Settlement delay: dispute window 2 epochs (settlement e+3 = 3 days)

**Recommendation: keep the sim value — dispute window 2
epochs.** Verification is deterministic: a dispute can only
succeed on a verification that has become wrong (spec change,
state-machine bug), which is discovered fast or not at all.
A longer window buys little safety and delays every payout —
and, per the B2 finding, lengthens the bootstrap a first
miner needs (bootstrap = window + 2 epochs = 4 days at
window 2; 7 days at window 5).

### 5. Verifier share: 0% (verifiers not paid separately)

**Recommendation: verifiers are NOT paid a separate share.**
The sim's 10% of the pool is simulation-only with no on-chain
path. The live rule is "node operation is the incentive" —
running a node (validating) is itself the incentive, via
block rewards / point rewards, not a separate verifier
payment. Paying verifiers 10% would need an on-chain path and
a justification for why verification (which every node does)
deserves a separate cut. If Boss wants verifiers paid, that is
a separate decision with its own on-chain design.

### 6. Evidence window: 2 epochs

**Recommendation: keep the sim value (ADR-027) — 2 epochs
(= 2 days).** Consistent with the dispute window.

### 7. Unbonding delay: 2 epochs (= 2 days)

**Recommendation: keep the sim value (ADR-009, placeholder)
— 2 epochs.** Consistent with the other epoch-counted delays.
Short enough that miners can access their stake, long enough
to deter a quick exit right after misbehavior. Tunable if the
unbonding rule (ADR-064 follow-up: can auto-bonded rewards be
unbonded, on what terms?) needs a longer delay.

## Part 2 — Recommended values for the B1 parameters

These are the most speculative numbers in this proposal — they
are my recommendations with reasoning, flagged as tunable.
Boss adjusts them freely.

### 8. Minimum bond: 1,000 SICASH

**Recommendation: 1,000.** Low enough that an early miner
reaches it quickly (at era-0 pool 14,384/day, a miner earning
even a small share reaches 1,000 in days), high enough to
deter dust validators. It gates validator activation (ADR-064):
a miner becomes an active validator once auto-bonded stake
reaches this amount.

### 9. Stake threshold S: 100,000 SICASH bonded

**Recommendation: 100,000.** With minimum bond 1,000, S =
100,000 means ~100 validators at minimum bond (or fewer with
larger bonds) — a healthy initial validator set. It is also
~1% of the first era's issuance (10,500,320), so the
threshold is reachable in the first era without requiring a
large share of early supply to bond. If S is never reached,
the height H (below) fires anyway.

### 10. Height H: 43,200 blocks (30 days)

**Recommendation: 43,200 blocks = 30 days at 60 s/block.**
Long enough for distribution (miners earn and bond) and for
the B2 bootstrap (4 days) plus ~26 days of post-bootstrap PoW
mining, but bounded — the PoW phase does not run indefinitely.
If the stake threshold is not reached in 30 days, the height
fires and PoS starts anyway.

### 11. Initial-set cap: 100 validators

**Recommendation: 100.** Cap the initial validator set at 100
(the top 100 by bonded stake at the transition; the rest join
later as the set grows). This bounds consensus overhead at the
transition. The BFT consensus handles 100 validators; the cap
is about the initial set, not a permanent limit.

## Part 3 — Next work directions (in order)

### A. Halving parameter modelling (simulator, like the B2 modelling)

Model the halving schedule (interval 730, cap 21M, pool
14,384/day, plus the B5 values above) in `sicash-economics`
before final approval — the same "model first" bar as B2
(ADR-069 note). Check: the emission dynamics over the first
eras, the genesis transient under the halving pool, the
interaction of burn (100/solution) with the pool, and whether
the first-era dilution is acceptable. Deliverable: scenarios +
a report with a recommendation, for Boss to approve.

### B. Implementation of the B1/B2/B5 rules (a build phase)

Once Boss approves the parameters, implement them in the node:
RandomX PoW, 60 s blocks + DAA, hybrid transition trigger,
auto-bond rewards, bootstrap epoch (burn suspended N = window
+ 2), block-based epoch trigger (1,440 blocks), halving
schedule, burn charge path (`BurnCategory::Mining`), minimum
bond / threshold / height / cap. This is a substantial build
phase (Phase 12 or equivalent) — it changes consensus,
economics, and the CLI. It needs its own brief and verification
(cargo test + local testnet), like the earlier phases.

### C. Fresh public testnet launch

After implementation: a fresh public launch (new genesis, new
chain id — proposed 6001401926297059331, suffix 0x03, never
reuse the old id; ADR-058). The current live bootstrap
(147.5.119.52:9333, pre-Phase-10 binary) cannot be upgraded in
place. The launch needs Boss's approval (host, chain id, and
the fate of the old chain).

### D. The smaller open items (can run in parallel with A/B)

- Fork tooling G4 (export-state / fork-genesis / verify
  commands) and diagnosability G1–G3 (chain_id in signed
  Hello, rejection logs with reasons).
- Q-09 (Tier 1 contribution definition — untouched), Q-19 gate
  items, Q-15 finality delay, bucket pruning, bridge
  follow-ups + relayer incentives (B6), ADR-060
  (`slashed_total`) implementation (lands with the next
  genesis).
- The coherent payout statement for the PoW (auto-bonded) vs
  point (spendable) layers (ADR-064/ADR-066 follow-up) and the
  unbonding rule for auto-bonded rewards.

### E. Independent review (the big open item)

Nothing permits mainnet or real value without an independent
review (Phase 11 finding). This is not a build task — it is a
decision about who reviews, when, and what scope. It gates
mainnet alongside B4.

## Summary table (recommendations only)

| Parameter | Recommended value | Status |
|---|---|---|
| Burn rate | 100/solution (flat) | Proposed |
| Minimum work | floor 8 bits, cap 128 bits, target 10/epoch, 4x clamp | Proposed (keep sim) |
| Concentration | No limit | Proposed |
| Settlement delay | Dispute window 2 epochs (settlement e+3 = 3 days) | Proposed (keep sim) |
| Verifier share | 0% (not paid separately) | Proposed |
| Evidence window | 2 epochs | Proposed (keep sim) |
| Unbonding delay | 2 epochs (= 2 days) | Proposed (keep sim) |
| Minimum bond | 1,000 SICASH | Proposed |
| Stake threshold S | 100,000 SICASH bonded | Proposed |
| Height H | 43,200 blocks (30 days) | Proposed |
| Initial-set cap | 100 validators | Proposed |
| Next work | A. Halving modelling → B. Implementation → C. Fresh launch → D. Small items → E. Independent review | Proposed order |
