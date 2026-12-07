# B2 modelling report — the three alternatives, modelled

**Status: modelling evidence, NOT a decision.** Boss chose
"model first, decide later" (ADR-065, 2026-11-29). This report
models the three B2 alternatives in `sicash-economics` so Boss
can choose on evidence. No mainnet rule is approved here. No
ADR is written by this report.

**Scope note (read first):** the simulator models the
point/burn economy (Phase 5) — agents solving tasks, paying
burn, earning point rewards — NOT PoW block production. The B1
PoW phase (RandomX, 60 s blocks) gives agents SICASH via block
rewards (auto-bonded per ADR-064); the B2 scenarios model how a
zero-balance agent earns its first *spendable* SICASH in the
point system. The scenarios are consistent with B1 (they do not
contradict ADR-061–064) but they model a different layer.

**Simulator extension (new in this work):** `lib.rs` gained a
stated payout path, because the honest gap in the original model
was that rewards were tracked but never became spendable
(ADR-031). New `PayoutMode`: `None` (original behaviour —
rewards tracked only), `Spendable` (settled rewards credit the
spendable balance), `Bonded` (settled rewards credit bonded
stake, per ADR-064). Plus `burn_from_bonded` (burn may be paid
from bonded stake) and `free_solutions_per_operator` (per-miner
waiver quota). The report also records `final_balances` /
`final_bonded`, so the closing equation is checkable:
initial + issued == final balances + final bonded + burned +
voluntary burned. Settlement is unchanged: epoch `e` settles
during epoch `e + DISPUTE_WINDOW_EPOCHS + 1` (window = 2, so
epoch 0 settles during epoch 3, credited at the end of epoch 3,
spendable for solving from epoch 4).

**The bar (same for every scenario):** (1) a zero-balance first
miner earns the first reward; (2) the burn binds afterwards (a
miner who cannot pay burn cannot keep earning); (3) supply
reconciles (the closing equation holds); (4) the payout path
(rewards → spendable) is stated explicitly, not assumed.

---

## (a) Bootstrap epoch, settlement-aware length — PASSES 4/4

**Mechanism modelled:** burn suspended for the first N epochs;
settled rewards credit the spendable balance
(`PayoutMode::Spendable`). Scenario:
`bootstrap_settlement_aware(N)`, 12 epochs, burn 100/solution,
one miner (power 10,000, zero balance).

**Parameters:** N swept 1..=8. **Measured minimum no-stall
N = 4 = DISPUTE_WINDOW_EPOCHS + 2.**

**Sweep (solutions per epoch, epochs 0–11):**

| N | per-epoch solutions |
|---|---|
| 1 | [39, **0, 0, 0**, 39, 10, 10, 10, 10, 10, 10, 10] |
| 2 | [39, 10, **0, 0**, 39, 10, 10, 10, 10, 10, 10, 10] |
| 3 | [39, 10, 10, **0**, 39, 10, 10, 10, 10, 10, 10, 10] |
| **4** | [39, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10] — no stall |
| 5–8 | identical to N=4 |

**Bar:** (1) PASS — epoch 0: 39 solutions, 0 burn, rewards
issued. (2) PASS — N=1 stalls epochs 1–3, N=3 stalls epoch 3
(the miner cannot pay burn, so it cannot earn). (3) PASS —
closing equation exact (N=4: issued 9,000,000 = balances
8,992,000 + bonded 0 + burned 8,000 + voluntary 0). (4) PASS —
payout path stated: rewards → spendable balance at settlement.

**What the length depends on:** the dispute window. N_min =
window + 2, because epoch 0's rewards settle at the end of
epoch window+1 and are spendable from epoch window+2. If the
dispute window grows, the bootstrap must grow with it. The
stall below the minimum always ends at epoch 4 (a bootstrap
freeze, not a death spiral — the settled reward, 1,000,000 to a
sole miner, dwarfs the burn). The resume epoch spikes to 39
solutions: while stalled, the difficulty loosens to the floor
(8 bits). N=5–8 add nothing — once the window covers the
settlement delay, extra free epochs are redundant.

**B1-consistency note:** independent of the PoW phase — the
bootstrap is in the point/burn layer. No B1 rule is touched.

---

## (b) Collapse into B1 — no burn during the PoW phase — (b1) FAILS the practical test, (b2) PASSES 4/4 with a fix

**Mechanism modelled:** burn suspended for the whole PoW era
(epochs 0..T−1, T = 6); the burn rule starts at the transition
(epoch 6, the height branch H of ADR-063). PoW-era rewards
auto-bond (`PayoutMode::Bonded`, per ADR-064). Two variants:
(b1) burn payable from spendable balance only (pure ADR-064 as
written); (b2) burn payable from bonded stake
(`burn_from_bonded`). Scenario: `pow_era_no_burn(T, flag)`,
12 epochs, burn 100/solution, one miner (power 10,000, zero
balance).

### (b1) Pure auto-bond — STRANDED

**Per-epoch solutions:** epoch 0: 39, epochs 1–5: 10 each;
**epochs 6, 7, 8: 0** (also 9–11: 0). The miner earns in the
PoW era, then stops dead at the transition. `final_balances[0]
= 0` (no spendable), `final_bonded[0] = 6,000,000` (rewards
auto-bonded), `total_issued = 6,000,000`, `total_burned = 0`.
Final difficulty falls to the 8-bit floor.

**Bar:** (1) PASS — earns the first reward in the PoW era.
(2) PASS in the letter (burn binds: the miner cannot pay, so it
cannot earn) — but this is the failure mode, not a success:
the miner is stranded. (3) PASS — closing equation exact
(6,000,000 = 0 + 6,000,000 + 0 + 0). (4) PASS as a statement —
payout path stated (rewards → bonded, no spendable path) — but
the statement reveals the gap: **there is no spendable path.**
(b1) as specified is INCOMPLETE. It needs an additional rule
(unbonding, burn-from-bonded, or a spendable share) to work.

**Threshold branch:** cumulative issued reaches the sample
threshold S = 2,000,000 at **epoch 4** (epoch 3 → 1,000,000;
epoch 4 → 2,000,000). So under these model numbers the
threshold branch would fire at epoch 4, before the height
branch (epoch 6) — the transition is whichever comes first.

### (b2) Burn payable from bonded stake — FIX WORKS

**Per-epoch solutions:** epoch 0: 39, epochs 1–11: 10 each —
**epochs 6, 7, 8: 10 each**, burn 1,000/epoch.
`final_balances[0] = 0`, `final_bonded[0] = 8,994,000`,
`total_issued = 9,000,000`, `total_burned = 6,000`.

**Bar:** (1) PASS. (2) PASS — burn binds (a miner with neither
balance nor bonded stake cannot solve; bonded depletes as it is
burned). (3) PASS — closing equation exact (9,000,000 = 0 +
8,994,000 + 6,000 + 0). (4) PASS — payout path stated:
rewards → bonded; burn payable from bonded stake.

**Two honest notes.** First, the fix working NECESSARILY raises
final bonded (8,994,000 vs 6,000,000 in b1): keeping the miner
earning issues 3,000,000 more rewards (epochs 6–8 solve and
settle) while burn consumes only 6,000. The property that
captures "burn consumes bonded" is the within-run one (bonded +
burned == issued), which holds exactly. Second, the trade-off:
burning bonded stake reduces the miner's validator weight —
the burn eats the security stake. That is the price of this fix
variant; unbonding (miner converts bonded to spendable, then
burns spendable) or a spendable share of rewards are the
unmodelled alternatives.

**B1-consistency note:** directly tied to B1 — the PoW era is
B1's PoW phase, the transition is B1's hybrid trigger (height
branch modelled at epoch 6; threshold branch computed from the
cumulative-issued curve). The finding is a B1×B2 interaction:
auto-bond (ADR-064) + burn-at-transition = stranded miner,
unless a spendable path is added. Note the model counts in
epochs, not blocks — the epoch count is a model scale, not a
block count.

---

## (c) Per-miner waiver — PASSES 4/4, with the Sybil multiplication demonstrated

**Mechanism modelled:** each operator's first N solutions cost
no burn (no bootstrap epoch). Payout path: settled rewards →
spendable balance. Scenario: `per_miner_waiver(N)`, 12 epochs,
burn 100/solution, one miner (power 10,000, zero balance); plus
a two-miner variant `per_miner_waiver_two_miners(N)`.

**Parameters:** N swept over [0, 10, 20, 40, 60, 80, 100, 120,
160]. **Measured minimum no-stall N_min = 60** — a true
minimum (N=59 stalls epoch 3; N=60 never stalls).

**Sweep (solutions per epoch, epochs 0–11):**

| N | per-epoch solutions |
|---|---|
| 0 | all 0 (nothing issued) |
| 10 | [10, 0, 0, 0, 39, 10, 10, 10, 10, 10, 10, 10] |
| 20 | [20, 0, 0, 0, 39, 10, 10, 10, 10, 10, 10, 10] |
| 40 | [39, 1, 0, 0, 39, 10, 10, 10, 10, 10, 10, 10] |
| **60** | [39, 10, 10, 1, 39, 10, 10, 10, 10, 10, 10, 10] — no stall |
| ≥80 | [39, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10] |

**What N_min depends on:** the quota must bridge epochs 0–3
(the epoch-0 reward settles at the end of epoch 3, spendable
from epoch 4), and the bridge cost is the actual solution rate
over those epochs: epoch 0 at the 8-bit floor gives 39
solutions (power 10,000 / 256), epochs 1–2 give 10 each, epoch
3 gives 1 (the quota is exhausted mid-epoch, but 1 > 0, so no
stall). N_min ≈ 39 + 10 + 10 + 1. It is NOT a portable
constant: a faster miner or a lower floor would need a larger
N, and it scales with the settlement delay. After the first
settlement the miner is rich (1,000,000 per settled epoch vs
~1,000–3,900 burn/epoch), so the waiver only ever matters for
the first 4 epochs. In every sub-minimum case the miner
recovers at epoch 4 — a bootstrap freeze, not a death spiral.

**Bar:** (1) PASS — zero-balance miner earns (N=60: 169
points, rewards issued). (2) PASS — N=10 solves epoch 0 then
stalls epochs 1–3; N=0 stalls every epoch (burn binds from
epoch 0). (3) PASS — closing equation exact (N=60 single:
issued 9,000,000 = balances 8,989,100 + bonded 0 + burned
10,900 + voluntary 0; two-miner: 9,000,000 = 4,522,417 +
4,469,883 + 7,700 + 0). (4) PASS — payout path stated:
rewards → spendable balance at settlement.

**Sybil bound — demonstrated, not solved:** two zero-balance
miners, N=60 each: per-epoch solutions [78, 19, 10, 10, 10,
…], no stall. Miner 0: 99 points, 4,526,317 rewards; miner 1:
98 points, 4,473,683 rewards. Both earn — the waiver is per
identity, so k identities → k×N free solutions (120 free here
vs 60 for one miner). The only bound is the real-world cost of
running a node per identity; the model does not charge for
identity creation, so the bound is stated, not enforced in the
model. (Note: the two-miner epoch 0 solves 78, not 39 —
combined power doubles the floor-rate burst, so difficulty
tightens faster and each miner's quota stretches further.)

**B1-consistency note:** independent of the PoW phase — the
waiver is in the point/burn layer. A new miner could use the
waiver to earn its first spendable SICASH without PoW mining.

---

## Comparison

| Alternative | Modelled? | Visibility | Main risk |
|---|---|---|---|
| Bootstrap epoch, settlement-aware length (a) | Yes — shape + measured length N = window + 2 | High: one window, in spec | Length must track the dispute window; a too-short window strands the miner for (window + 2 − N) epochs (recoverable freeze, not fatal) |
| Collapse into B1, no burn during PoW (b) | Yes — (b1) stranded, (b2) burn-from-bonded works | Highest: one trigger, in genesis spec | As specified (pure auto-bond) the miner is stranded at the transition — needs a spendable path; the modelled fix (burn-from-bonded) eats validator stake; unbonding / spendable share unmodelled |
| Per-miner waiver (c) | Yes — measured N_min = 60 | Medium-high: N in spec, per-identity rule visible | Sybil multiplication (k×N free); N is model-calibrated, not portable; needs a real identity cost to bound |

## Recommendation (RECOMMENDATION, not a decision — Boss decides)

**Leading candidate: (a) bootstrap epoch with settlement-aware
length, N = DISPUTE_WINDOW_EPOCHS + 2.** It is the only
alternative that passes the full bar as specified, with no
additional rule needed: the miner earns, the burn binds after,
supply reconciles, and the payout path is explicit. Its
parameter is derivable from the dispute window (so it tracks
automatically if the window changes), and its failure mode (a
too-short window) is a recoverable stall, not a strand.

**(b) is viable only with the fix.** As specified it strands
the first miner at the transition — that is a real finding, not
a modelling artifact. With burn-from-bonded (modelled, works)
it passes the bar, but the fix burns validator stake; with
unbonding or a spendable share (unmodelled) the trade-off is
different and unmeasured. Choose (b) only if Boss accepts the
extra rule and its trade-off.

**(c) is the weakest.** It passes the bar, but the Sybil
multiplication is demonstrated (k×N free) and the only bound is
the real cost of running a node — and N_min = 60 is calibrated
to this model's numbers (power, floor, settlement delay), not a
portable constant. It is a fallback if (a) is rejected, not a
first choice.

**What is still open (not decided by this modelling):** the
payout path for PoW block rewards vs point rewards (auto-bonded
per ADR-064 vs spendable — the two layers need one coherent
rule); the unbonding rule (delay, terms) if (b) is chosen
without burn-from-bonded; the identity-cost bound if (c) is
chosen; and the B5 parameters (minimum bond, reward pool,
emission) that set the real numbers behind the model values.

## Verification

`cargo test -p sicash-economics`: **21 passed, 0 failed**
(15 baseline + 6 new: 1 for (a), 2 for (b), 3 for (c)). Full
`cargo test --workspace`: see the commit message / parent
verification. New scenarios are in `all()`, so the
cross-scenario supply-reconciliation test covers them.
