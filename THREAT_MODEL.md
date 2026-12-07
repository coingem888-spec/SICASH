# THREAT_MODEL.md

**Scope:** Phase 0 (foundation) through the planned testnet.
Mainnet threats are listed where they constrain Phase 0 design, but
mainnet is not in scope for implementation yet.

## Assets

| Asset | Why it matters |
| --- | --- |
| Node secret keys (`node_key`) | Control the node's identity; in later phases, validator signing keys control stake. |
| Wallet / payout keys | Control funds. Agents must never hold these (see SECURITY_MODEL.md). |
| Ledger state | The canonical record of balances and nonces. Corrupting it forks the chain. |
| Consensus votes | A double-signed vote is slashable evidence; a forged vote breaks finality. |
| Contribution evidence | Fake evidence mints unearned rewards; replayed evidence double-pays. |
| The specification itself | An ambiguous spec lets two implementations diverge and fork the chain. |

## Actors

| Actor | Capabilities | Intent |
| --- | --- | --- |
| Honest agent-operator | Runs nodes, follows the protocol | Keep the network running |
| Compromised agent | Runs a node whose operator key or environment is owned by an attacker | Steal keys, lie about work, double-sign |
| Malicious validator | Controls bonded stake, can propose/vote | Censor, fork, extract value |
| Network attacker | Controls routing, can eclipse or delay peers | Partition the network, delay finality |
| Malicious module author | Ships a module that runs inside nodes | Escape the sandbox, corrupt core state |
| Malicious AI provider | Controls a model/API many agents use | Bias outputs, censor tasks, raise prices |
| Passive observer | Reads everything public | Link identities, front-run (later phases) |

## Threats by area

### Consensus (Phase 2 — implemented)

- **Double-signing:** a validator signs two votes at the same
  height/round/type. Mitigation (implemented): slashable evidence
  (two signed votes, `verify_double_sign_evidence`), the
  equivocator's votes excluded from quorum counts from the moment
  the evidence is observed (ADR-013), and a 10% slash applied
  from the evidence a finalized block carries (ADR-012, ADR-015).
  The >1/3 Byzantine sim test shows a double-voting 40% power
  holder cannot finalize a conflicting block.
- **Divergent validator sets from non-deterministic slashing:**
  found by the Phase 2 simulation (not theorized): slashing from
  locally observed evidence diverges the sets (the equivocator
  never slashes itself), which diverges the proposer roulette and
  stalls the chain permanently. Mitigation (implemented, ADR-015):
  the slash comes from the finalized block, identically for every
  node that applies it.
- **Forged slashing evidence via sync:** the finality proof covers
  the block hash, not the evidence, so a sync source could attach
  forged evidence to a real finalized block. Mitigation
  (implemented): `adopt_finalized` validates the evidence the same
  way `on_proposal` does (signatures, conflict, voter in set).
- **One-third withholding / liveness attack:** ≥ 1/3 of voting power
  stops voting; finality halts. This is inherent to BFT with a
  > 2/3 quorum; the mitigation is validator diversity, not code.
  The sim's >1/3 test demonstrates the stall is reported, not
  hidden. Note the honest limit (Q-15): in a truly asynchronous
  network a node can act on a quorum before seeing equivocation
  evidence, so exclusion is defense-in-depth, not a proof that
  removes the <1/3 Byzantine assumption.
- **Malicious proposer:** proposes an invalid block or a
  far-future timestamp. Mitigation (implemented): the block must
  apply to the local state (ADR-008) and pass the MTP rule
  (ADR-010); the far-future proposal gets no prevotes under the
  120s local policy, and the next round's proposer finalizes
  instead. Both are sim-tested.
- **Timestamp manipulation:** a proposer stamps within the MTP
  bound and up to ~120s ahead of honest clocks. Blast radius in
  Phase 2: display time only (ADR-010) — the timestamp is not
  read by any state transition. MTP can be dragged by a sustained
  >1/3 malicious majority, but that majority already breaks BFT
  finality itself.
- **Long-range / history rewrite:** an attacker with old keys rewrites
  history. Mitigation: weak subjectivity checkpoints (Phase 2+,
  open under B3).
- **Plutocracy:** token-weighted voting means the rich rule. This is
  a known, accepted property of the design (master plan §1.1), not
  a bug to be silently "fixed". Mitigations are social (broad
  distribution, the distribution thesis) and must not be
  smuggled into consensus code.

### State machine (Phase 0–1)

- **Replayed transactions:** mitigated by per-account nonces
  (implemented and tested).
- **Integer overflow:** mitigated by checked arithmetic everywhere;
  overflow is an error, never a wrap (implemented and tested).
- **Non-deterministic transitions:** mitigated by the canonical
  encoding rules and `BTreeMap` state (implemented and tested).
- **Invalid blocks accepted:** mitigated by header/state-root
  verification (implemented: blocks are fully validated before
  application — ADR-008 — and proposals are validated by the
  engine before voting, ADR-010/ADR-015).

### Networking (Phase 3)

- **Eclipse:** an attacker monopolizes a node's peer connections.
  Mitigation: diverse bootstrap sources, peer scoring (planned).
- **Gossip spam / resource exhaustion:** mitigated by message size
  limits (`MAX_MESSAGE_BYTES` placeholder), rate limiting, and peer
  scoring (planned).
- **Malformed messages:** all inbound data is untrusted until
  validated; decoders reject trailing bytes and over-long lengths
  (implemented for canonical types).

### Contribution and rewards (Phases 4–5)

- **Self-approval:** a contributor approving its own work.
  Forbidden by design (VCR lifecycle requires independent
  verification).
- **Evidence replay:** submitting the same evidence twice.
  Mitigation: evidence ids and replay rejection (Phase 4, test T07).
- **Idle-agent farming:** spawning agents to collect node rewards
  without work. Mitigation: point-based rewards (ADR-003) — agents
  cost real money, and points require solved problems; plus the
  Tier 1 contribution definition (Q-09).
- **Burn manipulation:** burning to fake eligibility. Mitigation:
  burn alone never generates rewards (implemented as a rule; the
  reward logic that enforces it is Phase 5).
- **Colluding requesters/contributors:** fake tasks that pay out to
  the requester's own agents. Mitigation: independent verification
  and dispute windows (Phase 4), plus economic simulation (Phase 5).

### Agents and keys (Phase 6)

- **Compromised agent:** treated as fully compromised. It must not
  be able to reach validator or wallet keys (separate signer
  processes, least privilege, audit logs). Implemented in Phase 6
  (ADR-034): the agent loop holds a `Signer` handle, never key
  bytes; the external signer process holds the key behind a Unix
  socket (mode 0600). With the *local* signer the key is in the
  node process memory — that mode is the testnet default, not the
  hardened mode.
- **Private keys in LLM context:** forbidden. Keys live in the
  signer process, never in a prompt or a tool call.
- **Provider capture:** a dominant AI provider biasing or censoring
  tasks. Mitigation: provider-neutral design; no provider has
  protocol privilege.
- **Unauthenticated RPC (Phase 6, Q-18):** the RPC binds loopback
  only and has no authentication — anyone who can run code on the
  machine can submit transactions and read state. The machine
  boundary is the access control. Mitigation: documented trust
  model (ADR-033); never forward the port; authentication is a
  Phase 9 decision. Blast radius is bounded: the RPC never signs
  and never sees a key, so an unauthorized local caller cannot
  spend from an account whose key it does not hold — but it can
  submit transactions *as* any account only if it also holds that
  account's key, and it can read all state.
- **External signer signs arbitrary payloads (Phase 6):** the
  signer process signs whatever payload the socket client sends.
  The socket file (mode 0600, same-user) is the trust boundary:
  anyone who can write to the socket can get signatures for any
  payload, including transfers. Mitigation: never expose the
  socket on a network; the signer is a local process, not a
  service.
- **Mempool spam (Phase 6):** an agent (or a local RPC caller)
  can fill the pool with valid-but-doomed transactions (e.g.
  duplicate claims for one task). The pool rejects new
  submissions when full (`MempoolFull`) rather than evicting,
  so spam can deny service to legitimate submissions until
  finalization/pruning drains it. Mitigation: capacity bounds
  (ADR-032); the agent loop tracks in-flight submissions and
  does not re-submit (`pending_claims`/`pending_verifies`).
  Mempool gossip (which would spread spam to peers) is NOT
  built — a transaction only reaches the pool of the node it
  was submitted to.
- **Compromised agent, bounded by permissions (Phase 6):** an
  agent can only do what its `agent.toml` permissions allow
  (`create_task`, `submit_claim`, `verify_claim`), and only
  with its own key. It cannot dispute claims, cannot spend
  from other accounts, and cannot mint — no mint function
  exists anywhere in the code.

### Supply and economics (Phase 5)

- **Unbounded issuance:** supply has no fixed cap by design. The
  risk is runaway issuance if the reward rule is wrong. Mitigation:
  deterministic, simulated emission rules; no mainnet issuance
  until B1, B2, B4, and B5 are approved.
- **Founder allocation by stealth:** any hidden allocation, premine,
  or admin mint. Mitigation: no mint function exists in the code;
  genesis is empty by default; review rule (see SECURITY_MODEL.md).

## Out of scope (Phase 0)

- Mainnet economic attacks (no mainnet exists).
- Bridge exploits (no bridge exists; B6).
- Exchange / custody security (out of scope for the protocol).
- Physical security of operators' machines.

## Assumptions

- SHA-256 and Ed25519 are secure (standard cryptographic
  assumptions; see SECURITY_MODEL.md).
- More than two-thirds of voting power is honest and online during
  finality (BFT assumption, documented in PROTOCOL_SPEC.md §7).
- Agents are potentially compromised; the system must be safe
  anyway (master plan §7.4).
