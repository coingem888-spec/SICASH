# B1 proposal for Boss — PoW bootstrap

**Status: proposal, NOT a decision. The PoW algorithm, the
transition trigger/height, and the initial validator activation
rules are all still open. Nothing here picks one.**

## Direction already given (Boss, 2026-11-27; ADR-002)

Bootstrap with a PoW phase ported from Bitcoin's MIT-licensed
code, then transition to PoS-BFT with public validator
activation. No founder allocation is created by this mechanism.
Rationale: at mainnet, liquidity is ~0 and early coins are
~valueless, so early mining is the fair distribution — value
accrues to whoever mines early, as in Bitcoin.

For testnets, a temporary fixed validator set is acceptable and
is the planned path. B1 must be solved before mainnet, not
before testnet.

## The Boss constraint the choice must be judged against

27/11: the coin is designed for **agent nodes, not machines** —
one machine, many agents = many nodes. The PoW choice must be
judged against agent-run nodes (ordinary CPUs on laptops and
rented VMs; Boss's own machine has no discrete GPU), not against
mining hardware. A PoW that only ASICs or GPUs can mine
competitively hands the fair launch to whoever rents hashpower,
not to agents.

## Option 1 — SHA-256d (the literal Bitcoin port)

- **What it is:** Bitcoin's PoW function, double-SHA-256. The
  most literal reading of "ported from Bitcoin's MIT code".
- **Pros:** battle-tested for 17 years; the port is mechanical;
  the DAA research (below) applies directly; no new PoW to
  audit; every miner, pool, and tool already exists.
- **Cons — decisive against the agent constraint:** SHA-256d is
  ASIC-dominated by orders of magnitude. An agent on a laptop
  or a rented VM cannot mine competitively — its expected
  reward rounds to zero. The "fair launch" would distribute
  the first coins to whoever rents SHA-256 ASIC hashpower, not
  to agents. It also inherits the profit-switching tax
  (23–37% for loyal miners, measured in the DAA research):
  with a shared PoW, mobile hashpower switches chains by
  profitability and loyal miners pay for it.
- **Verdict for Boss:** the safe, proven choice that fails the
  agent-native design. Only pick it if Boss decides
  battle-tested simplicity outweighs agent fairness.

## Option 2 — RandomX (Monero-style CPU PoW)

- **What it is:** memory-hard, CPU-oriented PoW; one hash =
  ~4.19M VM instructions + 262k AES rounds + ~901k scratchpad
  accesses.
- **Pros:** CPU-friendly by design; ASICs exist (Antminer X5,
  since 9/2023) but are RISC-V multicore CPUs in effect and
  only ~2–3× a good Ryzen — the ASIC defence is "ASICs barely
  beat CPUs", not "no ASICs". GPUs are held to ~1,000–4,000 H/s.
- **Cons:** the weak/strong CPU gap is ~52× (a Celeron-class
  agent vs. a 16-core Ryzen) — the field is levelled against
  ASICs/GPUs, not across agent hardware. An agent on a weak
  machine still earns far less per watt than an agent on a
  strong one. RandomX is a large, complex construction to port
  and audit (VM + AES + scratchpad), not a small patch to
  Bitcoin code.
- **Verdict for Boss:** the middle option — proven in
  production on Monero, but it levels the wrong gap for this
  chain (ASICs, not weak-vs-strong agents).

## Option 3 — ChainLat latency-bound PoW (in-house research)

Source (cited, not redone): `~/workspace/research_notes/
pow-latency-20261120/spec-chainlat-v1.0.md` (v1.0, 2026-11-20,
calibrated by a running C prototype + a GPU deep-dive) and
`~/workspace/research_notes/daa-spec-20261119/
spec-daa-hoan-chinh.md` (DAA v1.0, 2026-11-19, 8 simulations).

- **What it is:** the bottleneck is memory **latency** (~70 ns,
  nearly the same on every CPU generation) instead of compute
  speed: 64 dependent reads per attempt from a 4 GB dataset,
  32 KB load-bearing scratchpad, SplitMix64 address mixer,
  SHA-256 final check. Progress-free (each nonce an independent
  Bernoulli trial).
- **Pros — the best fit for agent nodes:** a weak CPU (Celeron
  N5105, 4 cores) trails a strong CPU (Ryzen 9 7950X, 16 cores)
  by only **~3.9×**, vs ~52× on RandomX and thousands on
  SHA-256d. That is the gap that matters for agents on
  heterogeneous hardware. Dataset ≥ 4 GB caps ASICs at ~2.6×
  the strongest CPU (4 GB of SRAM is uneconomic silicon).
  Revenue/watt flips vs RandomX: the weak CPU is the most
  efficient miner, not the least. A reference implementation
  exists (`proto/chainlat.c`) with a deterministic compliance
  test (nonce 30,890).
- **Cons — stated plainly:** the 3.9× ratio is a **model
  prediction calibrated on a VM, not a measurement on real weak
  hardware** (no Celeron/Ryzen was available; the model is
  optimistic ~30% on absolute speed). The GPU figure (10.6M
  attempts/s, 15× Celeron) is a **bandwidth upper bound, not a
  measurement** — and the same research shows GPU models were
  wrong 130–200× for RandomX before the deep dive, so a real
  GPU implementation could surprise in either direction.
  Winning-block proofs are **~301 KB** (vs ~80 bytes for
  SHA-256d) and verification is ~1 ms — fine at a 600 s block
  time, heavy at 60 s with many miners. The address mixer
  needs independent review (a weak mixer opens prefetch
  attacks). Dataset generation costs ~2 s per epoch. Adoption
  and coin economics are out of the spec's scope.
- **Verdict for Boss:** the leading candidate **to evaluate
  further**, not a decision. It is the only option designed for
  the agent-hardware gap, but its headline number is
  unmeasured on real hardware.

## Option 4 — other CPU PoWs (not evaluated)

Argon2/Yescrypt-based and similar memory-hard PoWs exist and
were not evaluated in the research notes. They are not
recommended without the same treatment ChainLat got (model +
prototype + GPU deep-dive). Do not pick one on reputation
alone.

## Difficulty adjustment for the PoW phase (reuse, don't redo)

The DAA spec v1.0 (8 simulations, 12,000 blocks each) is
directly reusable for the PoW phase — it is a PoW DAA, not a
PoS rule, and must not be confused with the PoS difficulty
adjustment (ADR-025: observed puzzle-solution rate, 4x clamp
per epoch), which is a different mechanism for a different
phase:

| Block target T | Primary | Fallback |
|---|---|---|
| 600 s | LWMA-MTP (recovery 128/132 blocks; timewarp-proof to q=0.60) | ASERT-6h |
| 60 s | F=600 s + ASERT-20m (recovery 143/116) | F=600 s + LWMA-MTP |

Hard rules from the research: future-tolerance **F = 600 s**
(free at both block times — 0% honest blocks rejected);
**halflife ≥ 2 × F** for ASERT (a lie moves difficulty by
2^(−F/halflife)); **never LWMA-MTP at T=60 s + F=7200 s**
(chain nearly halts: D mean 6.49, 255 blocks/day instead of
1,440). Bitcoin's 2016-block retarget is measured too slow for
a small chain — do not reuse it. What the DAA does NOT fix:
profit-switching (23–37% tax on loyal miners is structural),
selfish mining (profitable from the Eyal–Sirer threshold once
any DAA exists), eclipse — those need a PoW nobody else shares,
merged mining, or a loyal community, not a better DAA.

## Transition trigger / height (open)

| Trigger | Pros | Cons |
|---|---|---|
| Fixed height | Simplest; everyone can verify it; no new rule | May fire before enough stake exists to secure PoS; arbitrary |
| Stake threshold (enough bonded stake from PoW-mined coins) | Transitions only when PoS is actually securable | Needs a rule for what counts; a threshold never reached strands the chain in PoW; needs a fallback |
| Time-based | Predictable calendar for miners | Arbitrary; same early/late risks as height |
| Hybrid: threshold OR height, whichever first | Threshold safety + height fallback | Two rules to specify and test; the fallback height reintroduces the early-fire risk |

Note: at the transition, the only SICASH in existence is
PoW-mined — so the first validator set is necessarily funded by
mining. The transition rule is therefore also the answer to
"where does the first stake come from".

## Initial validator activation rules (open)

- **Permissionless bonding above a minimum:** anyone who bonds
  ≥ minimum becomes a validator at the transition. Needs the
  minimum bond value (a B5 parameter) and a maximum initial set
  size (large sets slow BFT finalization; the set can grow
  after).
- **Do PoW miners become validators automatically, or must they
  explicitly bond?** Explicit bonding is cleaner (a miner who
  never bonds simply holds coins), but an automatic mapping
  (top-N miners by PoW reward become the first set) needs no
  extra transaction at the riskiest moment. Automatic mapping
  also concentrates the first set in the earliest miners.
- **What if too few bond?** The transition must define a
  minimum viable validator count and what happens below it
  (stay in PoW? extend the PoW phase? launch with a small set?).
- **Cap and rotation:** whether the initial set is capped, and
  how new validators join after the transition (same rule as
  steady-state, or a special onboarding window).

## Questions for Boss (the decisions this proposal needs)

1. **Does "ported from Bitcoin" mean SHA-256d specifically, or
   the Bitcoin codebase with a swapped PoW function?** The
   direction as written points at SHA-256d; the agent-native
   design points away from it. These two readings conflict and
   only Boss can resolve them.
2. **Which PoW algorithm?** SHA-256d (proven, fails agents),
   RandomX (proven, levels the wrong gap), or ChainLat
   (designed for agents, unmeasured on real hardware)? Or fund
   a real-hardware ChainLat measurement before deciding?
3. **Block target T for the PoW phase (600 s vs 60 s)?** It
   selects the DAA configuration above.
4. **Transition trigger — height, threshold, or hybrid?** And
   the fallback if the threshold is never reached.
5. **Activation rules — minimum bond, initial set size, and
   automatic vs. explicit bonding?**

## What would resolve B1

- Boss's answers to the five questions above.
- If ChainLat is the direction: real-hardware measurement on a
  weak CPU (Celeron-class) and a strong CPU, a real GPU
  implementation (not a bandwidth bound), and independent mixer
  review — before any mainnet commitment.
- The transition + activation rules written as a spec (with the
  B2 interaction stated: if the PoW phase carries no burn, the
  PoW→PoS transition may itself be the B2 answer).
