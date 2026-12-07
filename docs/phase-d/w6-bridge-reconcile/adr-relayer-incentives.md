# ADR-102 — Relayer incentives (B6, Phase D W6)

- **Status:** mechanism decided (simulation); fee VALUES and set-update funding are a DECISION PACK for Boss (see §5). Do NOT treat the numbers below as decided — the policy defaults to zero and every number in the simulation is a test parameter.
- **Context:** B6 (OPEN_QUESTIONS.md). The relayer was a stub with no fees (ADR-042): withholding a certificate is safe but illiquid, and liveness is unmodelled. ADR-055 added a second incentive question: set-update liveness — a destination that stops updating its tracked set is exposed to forgery by a rotated-out set within its 100-height staleness window. The bound forces the issue (mints stop unless the set is refreshed); it does not solve a destination that never refreshes. This ADR decides the fee mechanism and names what it does not decide.

## Decision

- **Sender-pays, quoted at lock/burn time, fixed per message.** The locker (lock direction) or the burner (burn direction) pays the delivery fee. The fee is `flat + amount * bps / 10_000`, capped at `max_fee` when one is set, computed once when the message is created and never repriced while it is in flight. A fixed quote is what makes the escrow exact: the payer knows the cost before locking, and the relayer knows the reward before delivering.
- **Escrowed in native, on the escrowing chain, as ordinary transfers.** The fee moves payer → pair-owned escrow account at lock/burn time, and escrow → delivering relayer on the first successful delivery. The escrow account is an ordinary account on the chain; there is no new ledger and no state-machine change, so the supply books still close (the fee is a balance, like any other). The fee for a lock is escrowed in source-native on the source chain; the fee for a burn is escrowed in destination-native on the destination chain.
- **Paid on first delivery only.** The mint/release that first applies the message pays the fee. A duplicate delivery is rejected as a replay by the state machine and pays nothing — there is no double-pay by construction, and no second relayer can claim the same fee after the first delivery lands.
- **Reclaimable after 100 heights with no delivery.** If nobody delivers within `BRIDGE_FEE_RECLAIM_AFTER_HEIGHTS = 100` heights on the escrowing chain, the payer may reclaim the fee. The timeout mirrors the light-client staleness bound (100 heights), so a fee outlives any certificate that can still be delivered under the tracked set, and no longer. A delivery after reclaim still mints/releases — the message is still valid — it just pays no fee. The reclaim bounds the locker's loss from withholding to the lock's illiquidity, never the fee.
- **Withholding earns nothing.** A relayer that withholds a certificate forgoes the fee and the payer reclaims it. Withholding is not slashed (it is safe-but-illiquid, not a fault — see the fraud-recovery ADR); it is priced out, not punished.
- **Liveness is a race, in production.** Delivery is permissionless: any relayer may deliver any certificate, and the first valid delivery wins the fee. That race is what buys liveness — a withholder is routed around by the next relayer, not waited on. The simulation has ONE relayer identity, so the race degenerates to "delivery wins"; the multi-relayer race itself is not modelled (see §4).

## What the simulation implements

In `crates/sicash-bridge` (`pair.rs`; no state-machine change):

- `FeePolicy { flat, bps, max_fee }` with `fee_for(amount)` (saturating, capped). Default is zero — with the default policy the pair behaves exactly as before.
- `BridgePair::set_fee_policy`, `fee_escrowed_total()`, `fees_paid_total()`, `escrow_address()`.
- `lock` / `burn` escrow the fee first (after a balance pre-check: the locker must cover amount + fee, refused before anything lands), keyed by the message id the lock/burn will carry — the lock/burn nonce is known before the transfer (the transfer consumes nonce `n`, the lock nonce `n + 1`), so the escrow is recorded under the exact id the certificate will have. If the lock/burn then fails (unreachable after the balance check, barring a state-machine bug), the fee stays escrowed under that id and is reclaimable after the timeout — never lost, never silently kept.
- `mint` / `release` pay the fee on the first successful delivery (`pay_fee`); a failed payment keeps the escrow in place (retryable, reclaimable) and never fails the delivery that already landed.
- `reclaim_fee(message_id)` — refused before the timeout (`FeeNotYetReclaimable`), missing afterwards (`FeeEscrowNotFound`), pays the payer in full at/after the timeout.
- Tests (`pair.rs`): `fee_paid_on_first_delivery_only`, `fee_proportional_and_capped`, `fee_withheld_stays_escrowed_and_reclaimable_after_timeout`, `zero_fee_default_unchanged`, `locker_who_cannot_cover_fee_is_refused_before_anything_lands`.

## What this does NOT close

- **Multi-relayer race.** One relayer identity in the simulation. A second relayer identity (separate key, separate submission path, competing for the same fee) needs pair support for multiple submitters and is follow-up work.
- **Set-update liveness.** A set update is also a transaction someone must submit — and the fee above does NOT cover it: the fee is per lock/burn message, and a set update carries no message and no payer. A destination whose set goes stale stops minting even when relayers are paid. See §5, decision (2).
- **Fee values.** Flat / bps / cap are policy parameters, not decided values. The simulation uses flat 10 and (5 + 1%, cap 12) only as test numbers.
- **Production fee payment.** In production the fee cannot be two separate transactions (lock, then fee transfer): a lock visible before its fee is escrowed can be delivered before the fee exists. The production form is one atomic step — a `BridgeOp::Lock` carrying a fee field, with the state machine moving amount + fee in the same transition. The simulation's two-step is an approximation; do not carry it into a real bridge.
- **Deduct-from-mint alternative.** The fee is paid ON TOP of the amount (the recipient gets the full amount). The alternative — deduct the fee from the minted amount (recipient gets amount − fee) — needs a state-machine change to the mint transition and is not implemented. See §6.

## Decision pack — needs a Boss decision (NOT decided here)

1. **Fee values.** Flat, bps, and cap per message — in what token units, and who sets them (fixed protocol constants? per-pair governance? market-priced by relayers?). The economics (relayer operating cost vs. locker willingness to pay vs. dust-message spam) cannot be derived from the mechanism alone.
2. **Who funds set-update delivery.** Options: (a) the chains' treasuries pay a per-update bounty; (b) a per-pair subscription (lockers pre-fund an update pot at pairing); (c) the relayer who delivers a set update takes a cut of the next mint fee; (d) no incentive — updates are a public good validators run themselves. Each has a different failure mode (a starves if the treasury empties; b needs a funding transaction; c delays the update until the next mint; d is the status quo that ADR-055 already flagged). No recommendation is made here — the failure mode is the decision.
3. **Timeout value.** 100 heights mirrors the staleness bound. Confirm it, or re-derive it from the source chain's block time and the relayer market's actual delivery latency once either is measured.
4. **On-top vs deduct-from-mint.** On-top is implemented (simpler, no consensus change). Deduct-from-mint makes the recipient pay and needs the state machine to split the mint. The choice is economic (who bears the cost) as much as technical.

## Alternatives considered

- *Deduct the fee from the minted amount:* rejected for this phase — it changes the mint transition (consensus change) for a question that is economic first. Revisit if on-top proves unworkable (e.g. lockers refuse to pre-fund fees for large locks).
- *Bond/slash relayers for withholding:* rejected — withholding is safe-but-illiquid, not a fault; there is no attribution (a relayer that never saw the certificate is indistinguishable from one that withheld it), and a bond without attribution punishes the honest. Liveness is bought by the race, not by punishment.
- *Protocol-funded relayer subsidy (treasury pays per delivery):* rejected — there is no treasury and no issuance earmarked for it, and a subsidy without a payer is a liability, not an incentive.
- *No fee (status quo):* rejected — it leaves liveness unmodelled, which is exactly the B6 gap this ADR was asked to close.
