# B2 proposal for Boss — first miner and mining burn

**Status: proposal, NOT a decision. No mainnet rule is approved here.**

## The problem (OPEN_QUESTIONS.md B2)

The first miner should receive the first mainnet reward, but
mining requires burn, and the miner holds no SICASH before
mining. How does the first valid burn occur?

**Hard constraint (Boss, stands):** do not hide a founder-funded
allocation inside the design. Any bootstrap mechanism must be
visible in the spec. No founder allocation, no mint, no freeze,
no admin (ADR-056 / B3).

## What is modelled — the bootstrap epoch (verified shape)

Modelled in `sicash-economics` (Phase 5, ADR-031) and re-verified
in Phase 11 (15/15 economics tests pass):

- Epoch 0 suspends the burn. The first miner with a zero balance
  earns the first (simulated) reward. From epoch 1, burn is
  required, and a miner who still holds nothing solves nothing.
- This validates the mechanism's **shape**: a bounded,
  publicly visible burn holiday lets a broke miner start, and
  re-imposing burn afterwards preserves the burn rule for
  everyone else.

## What the model itself reveals (honest gap)

The simulated reward never becomes spendable balance — the
simulator tracks rewards separately and never credits an
operator's balance (ADR-031: no mint exists anywhere). So the
model proves "the first miner earns the first reward" but NOT
"the first miner can pay the burn in epoch 1". In the model the
miner is still broke in epoch 1 and stops solving.

Worse, the settlement delay makes a 1-epoch bootstrap too short
by construction: points from epoch `e` settle (and could only
then become spendable) at epoch `e + DISPUTE_WINDOW_EPOCHS + 1`
— epoch 4 for epoch-0 points under the sim values (window = 2).
A bootstrap that ends at epoch 1 strands the first miner for
epochs 1–3 with no way to pay burn. Any bootstrap-epoch rule
must answer this, one of two ways:

- **(a)** the bootstrap window lasts until the first reward
  settles and becomes spendable (≥ 3 epochs after the first
  points under sim values, longer if the dispute window grows);
  or
- **(b)** rewards credit balances before burn is enforced —
  which needs a real mint/payout path that does not exist yet
  (ADR-031) and must be designed, not assumed.

## The unmodelled alternatives

### Alternative 1 — alternative burn funding

Someone or something else funds the first burn: e.g. the
protocol lets the first miner's burn be paid from a later
reward (burn-on-credit), or a public, visible bootstrap fund
pays it, or the first burn is waived per-miner rather than
per-epoch (each new miner's first N solutions are burn-free).

- Trade-offs: burn-on-credit is the most complex — it needs a
  debt record, a default rule, and a cap, or one miner can
  borrow infinitely. A visible bootstrap fund is simple but
  looks like a founder allocation unless its source, size, and
  exhaustion rule are in the spec in plain sight. Per-miner
  waiver is the most Sybil-friendly: a new identity gets a free
  pass every time, so the waiver must be small and the identity
  must cost something (it does — agents cost real money — but
  the waiver still multiplies).
- None of these is modelled. Each needs a simulator scenario
  before it can be compared honestly with the bootstrap epoch.

### Alternative 2 — protocol-defined initial mining transition

Define the launch itself as a transition: the chain starts in a
named initial-mining mode (no burn, or burn = 0) and switches
to the burn rule at a defined trigger — a height, an epoch, or
a stake/supply threshold — written into the genesis spec.

- Trade-offs: this is the cleanest to specify and the easiest
  to verify (one rule, one trigger, visible to everyone). It is
  also the most rigid: if the trigger is a height and too few
  miners showed up, the chain enters the burn era with almost
  no distribution; if the trigger is a threshold that is never
  reached, the chain stays in the free era indefinitely. A
  threshold trigger needs a fallback (e.g. "or height H,
  whichever comes first").
- Note the overlap with B1: if the PoW bootstrap phase has no
  burn requirement at all, the PoW→PoS transition IS this
  alternative — the initial mining transition and the PoW
  phase could be the same event. That would collapse two open
  questions into one rule, but it ties B2's fate to B1's
  transition design, which is itself still open.

## Comparison

| Alternative | Modelled? | Visibility | Main risk |
|---|---|---|---|
| Bootstrap epoch (burn suspended epoch 0) | Yes — shape holds | High: one window, in spec | Too short vs. settlement delay; first miner stranded epochs 1–3 unless window ≥ settlement |
| Alternative burn funding | No | Medium: fund source must be explicit or it reads as founder allocation | Credit needs debt rules; fund needs exhaustion rule; per-miner waiver is Sybil-friendly |
| Protocol-defined initial mining transition | No (but overlaps B1) | Highest: one trigger, in genesis spec | Rigid trigger; threshold may never be reached; height may fire too early |

## Recommendation (for Boss to decide, not decided)

1. **Keep the bootstrap epoch as the leading candidate** — it is
   the only one with a verified shape — but fix its length
   against the settlement delay: the window must cover
   first-points → settlement → spendable balance, not just
   epoch 0.
2. **Do not approve any alternative until it is modelled.**
   Alternative burn funding and the initial mining transition
   need simulator scenarios (same bar as the bootstrap epoch)
   before a fair comparison exists.
3. **Decide together with B1.** If the PoW phase carries no
   burn, the B2 problem may already be solved by the B1
   transition — but only if the transition trigger and the
   burn start are the same event, stated explicitly.

## What would resolve B2

- A simulator scenario for each unmodelled alternative, run
  against the same bar (zero-balance first miner earns; burn
  binds afterwards; supply reconciles).
- A stated bootstrap length tied to the settlement delay, and
  a real (designed, not assumed) path for rewards to become
  spendable balances.
- Boss approval of one alternative, written into the spec with
  the no-hidden-allocation constraint satisfied in plain sight.
