# ADR-103 — Bridge fraud handling and recovery (B6, Phase D W6)

- **Status:** mechanism decided (simulation); in-state fraud evidence, halt authority, and bridge-fault slashing are a DECISION PACK for Boss (see §5). The bridge stays simulation/testnet-only (ADR-045): nothing here authorizes real value.
- **Context:** B6 (OPEN_QUESTIONS.md). The state machine already rejects forged certificates — field binding (the message must match the signed source transaction), Merkle inclusion, finality proof against the tracked set, replay protection — so a forged mint cannot land whether or not anyone is watching. What did not exist: (a) a record that a fraud attempt happened (evidence), (b) any consequence for the forger (slashing), (c) any procedure for a halted bridge (what "halted" means, who halts, how recovery proceeds). This ADR decides (a) and (c) at the simulation level and names (b) as undecided.

## Decision

### Fraud evidence: the rejected certificate IS the evidence

- A fraud attempt is a certificate that fails verification — at the orchestrator gate (`verify_certificate`) or in the state machine (field binding, inclusion, finality) — recorded as `(message_id, rejection)`. The rejection is the evidence: it names exactly which check caught the forgery (empty proof, bad signature, unknown voter, no quorum, stale set, certificate mismatch, inclusion failure). The forged certificate itself is preserved with the entry (the pair holds the certificate the caller submitted), so the evidence is independently re-checkable: anyone can re-run the same verification and get the same rejection.
- **A replay is NOT fraud.** A duplicate delivery of a valid certificate is expected behaviour (relayers retry; networks duplicate) and is rejected as a replay by the state machine. Logging replays as fraud would drown the log in noise and let anyone frame an honest relayer by re-delivering its certificate. The log records verification failures only.
- **A halt refusal is NOT fraud.** Refusing delivery because the bridge is halted says nothing about the certificate. It is not logged.
- **The state machine is the enforcement point, the log is observability.** A forged certificate cannot mint whether or not anyone logs it. The log exists so an operator can see the attempt, attribute it, and decide whether to halt — it does not make the rejection any stronger.

### Halt: an operator circuit breaker that gates delivery only

- `BridgePair::halt(reason)` refuses every `mint` / `release` with `BridgeHalted` until `resume()` is called. The halt gates delivery ONLY: locks, burns, and set updates keep working while halted. That asymmetry is deliberate — a halt that also stopped locks would strand lockers with no way to act, and a halt that stopped set updates would make recovery impossible (recovery needs a set update; see below).
- The halt is an operator judgment call, not an automatic trigger. A single forged certificate must NOT halt the bridge automatically: forging a certificate is cheap (anyone can submit a bad one), so an automatic halt on first fraud would let anyone halt the bridge at will — a denial-of-service with a one-transaction cost. The operator halts on a pattern (repeated forgeries, a suspected compromised validator set, a stalled source chain), not on one entry.
- The halt reason is recorded (`halt_reason`) so a later reader knows why delivery stopped.

### Recovery procedure (the drill)

When the bridge is halted, recovery proceeds in this order — each step is exercisable in the simulation, and the drill test runs all of them:

1. **Halt.** `halt(reason)`. Delivery stops; the backlog of undelivered certificates keeps growing on the source chain (locks keep landing).
2. **Diagnose.** Read the fraud log (what was forged, which check caught it), run `reconcile()` (do the books balance?), and check the tracked set's age (is the destination's set stale for the source chain's current height?).
3. **Refresh or rotate the set.** If the diagnosis points at the validator set — a rotation the destination has not learned, or a set old enough that its keys may be compromised — deliver a set update (`refresh_*_tracked_set`, or `rotate_*_validators` + update). This step works while halted, by design. If the diagnosis points elsewhere (a single forged certificate, a relayer bug), skip it: the set is fine.
4. **Resume.** `resume()`. Delivery is allowed again.
5. **Drain the backlog.** Deliver the pending certificates in order (the relayer's queue is untouched by the halt). Each delivery re-verifies against the (possibly refreshed) set; any certificate that no longer verifies is rejected and logged, not forced through.
6. **Post-mortem.** The fraud log entries from the incident are the post-mortem's input: which messages were forged, whether any valid message was caught in the halt, and whether the books balanced throughout (`reconcile().balanced` at every step).

### A staleness trap in step 3 (found while writing the drill)

A refresh taken AFTER later locks land makes the tracked set newer than the earlier locks' headers — and the staleness bound refuses a header older than the tracked set ("a set from the future cannot have finalized that header"). So the refresh must be taken at the height of the oldest undelivered lock, or the backlog must be drained in height order with a refresh before each height band. In the drill: refresh first (current as of the first lock's height), then lock the second message, then resume and drain both. A recovery runbook that refreshes "to latest" and then drains old locks will fail closed — correctly, but confusingly if the operator does not know why. This trap is a property of the symmetric staleness bound (ADR-055), not of the halt, and it belongs in the runbook.

## What the simulation implements

In `crates/sicash-bridge` (`pair.rs`; no state-machine change):

- `FraudAttempt { message_id, error }` and `BridgePair::fraud_log` (recorded by `mint` / `release` on verification or submit failure, except replays and halt refusals).
- `BridgePair::halt(reason)` / `resume()` / `is_halted()` and `BridgeError::BridgeHalted`.
- Tests (`pair.rs`): `forged_finality_is_logged_as_fraud` (empty proof → `LightClient(EmptyProof)`, logged), `tampered_message_is_logged_as_fraud` (amount 400 → 900 → `BridgeCertificateMismatch`, logged), `replay_is_not_fraud` (double mint → replay error, log stays empty), `halted_bridge_refuses_delivery_and_recovers` (halt → refusal, refresh + lock-while-halted, resume, drain both, books balanced).

## What this does NOT close

- **In-state fraud evidence.** The log lives in the pair (the orchestrator), not in consensus state. A node that bypasses the orchestrator and submits a forged mint directly gets rejected by the state machine — but the rejection leaves no in-state record. Whether a `FraudEvidence` transaction should exist (and what it would do) is decision (1) below.
- **Bridge-fault slashing.** There is no slashing for bridge faults: no offense is defined, no stake is attributable, no amount is set. See §5, decision (3). Note the attribution problem: a forged mint certificate is submitted by whoever submits it, and submission is permissionless — the forger is not necessarily a validator, and the submitting relayer may be an innocent carrier of someone else's forgery. Slashing the submitter punishes the messenger.
- **Halt authority.** In the simulation the operator halts by calling a method. In production "the operator" needs a definition (a key? a validator vote? an automatic rule with a threshold?). See §5, decision (2).
- **Validator equivocation as a bridge fault.** A validator that double-signs precommits IS slashable through the existing equivocation path (ADR-013/ADR-015) — that is consensus evidence, not bridge evidence. What the light client does not do yet is TRACK equivocation (see the `next_validators_hash` ADR): a set update attested by a quorum that includes a known equivocator is still accepted. The fraud log does not cover that case; the equivocation design does.

## Decision pack — needs a Boss decision (NOT decided here)

1. **Should a `FraudEvidence` transaction exist in-state, and what does it do?** Options: (a) record-only (the evidence is committed to by the state root, for later adjudication, with no immediate effect); (b) record + halt (submitting valid fraud evidence halts delivery until an operator resumes); (c) no in-state evidence — the orchestrator log plus the state machine's rejection is enough. (b) is the dangerous one: if anyone can submit evidence, anyone can halt the bridge — the same DoS as automatic halt, one transaction cheaper. If (b), evidence submission needs its own authorization (a bond? a validator signature?).
2. **Who may halt?** Options: (a) a single operator key (simple, centralised, the key is a target); (b) a validator vote (decentralised, slow — a halt that needs a vote may arrive after the damage); (c) automatic on a threshold (e.g. N fraud attempts in M heights — needs the threshold decided, and the DoS analysis from §"Halt" redone for the threshold). No recommendation is made here.
3. **Bridge-fault slashing: what offense, whose stake, how much?** Candidate offenses: (i) a validator whose precommits attest a forged set update (equivocation-adjacent — already covered by the equivocation path, not a new offense); (ii) a relayer that delivers a certificate it knew was forged (unknowable — knowledge cannot be proven from the certificate); (iii) none — the bridge's safety comes from verification, not punishment, and the only consequence of fraud is the failed delivery. The honest assessment: (iii) is the coherent default given the attribution problem, and (i)/(ii) need a proposer to show how attribution works before they are decided.

## Alternatives considered

- *In-state pause flag (a consensus `BridgeOp::Pause`):* rejected for this phase — it is a consensus change that needs the governance design of decision (2) first. The orchestrator halt models the procedure; the enforcement point can move in-state once the authority is decided.
- *Automatic halt on first fraud:* rejected — one forged certificate is cheap to produce, so it hands any attacker a one-transaction bridge halt (denial-of-service). Halt stays an operator judgment call.
- *Slashing the submitting relayer:* rejected — submission is permissionless and the submitter may be an innocent carrier; punishing the messenger does not attribute the forgery and discourages honest relaying.
- *No fraud log (rejection is enough):* rejected — without a record the operator cannot distinguish one probe from a campaign, and cannot write the post-mortem the recovery procedure needs. The log is cheap and the rejection is unchanged.
