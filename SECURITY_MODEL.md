# SECURITY_MODEL.md

## Assumptions

1. **Cryptography:** SHA-256 is collision-resistant and Ed25519
   signatures are unforgeable. If either assumption breaks, the
   protocol must migrate (B3, open). No custom cryptography is used
   anywhere in this repository.
2. **Honest supermajority:** more than two-thirds of the active
   voting power is honest and online when finality is required.
   Below that threshold the protocol guarantees safety (no
   conflicting finalized blocks) but not liveness. Phase 2
   implements the mechanism behind this assumption: finality needs
   >2/3 of power in precommits, votes from validators with
   observed double-sign evidence are excluded from quorum counts
   (ADR-013), and a >1/3 Byzantine double-voter stalls the height
   instead of finalizing a conflict (sim-tested). Honest limit:
   in a truly asynchronous network a node can act on a quorum
   before seeing equivocation evidence, so the exclusion rule is
   defense-in-depth, not a proof that removes this assumption
   (Q-15).
3. **Agents are potentially compromised.** The design must remain
   safe when an individual agent is fully owned by an attacker
   (master plan §7.4).
4. **No trusted third party.** There is no foundation, no admin, no
   central server, and no privileged AI provider in the protocol.
   Any component that requires one is a design defect.

## Key handling rules

- **Node keys** (`node_key`, Ed25519 seed): stored in the data
  directory, file mode `0600`, never printed in full, never logged.
  `sicash-node init` refuses to overwrite an existing key.
- **Agent keys** (`agent_key`, Phase 6, ADR-034): separate from the
  node key, same handling (mode `0600`, never printed). The agent
  loop holds a `Signer` handle, never key bytes. The external
  signer (`sicash-node signer`) holds the key in its own process
  behind a Unix socket (mode `0600`); the socket file is the trust
  boundary — it signs any payload it is given, so it must never
  be exposed on a network socket.
- **Validator keys** (Phase 2): signing keys live in a dedicated
  signer process, separate from the agent and from the node. The
  agent requests signatures; it never sees the key.
- **Wallet / payout keys:** never held by an agent. Payout addresses
  require explicit cryptographic authorization by the operator.
  Agents must not automatically access private keys.
- **No private keys in LLM context.** Keys, seeds, and mnemonics
  must never appear in a prompt, a tool call, a log line, or a
  test fixture. Test fixtures use fixed, public, valueless keys.
- **Key rotation** is supported by design (new keypair, new node
  identity); the rotation procedure for validators is a Phase 2
  task.

## Dependency security

See ADR-005. Rules:

- std-first; every dependency is justified in DECISIONS.md.
- Pure Rust for cryptography; no C bindings for crypto.
- `Cargo.lock` is committed; upgrades to cryptographic
  dependencies require reading the changelog and re-running the
  full test suite.
- No dependency may introduce central control (no phoning home, no
  accounts, no gated functionality).

## Code review rules (no-hidden-control)

The following are defects by definition, in code or in docs:

- Founder keys, admin mint functions, central reward approval,
  central validator registration, central task verification, hidden
  upgrade keys, provider-specific consensus privileges.
- Any mint function. (There is none in Phase 0.)
- Any path that lets a module change consensus, voting power, supply
  accounting, issuance, burn accounting, genesis identity, or block
  validity.

Review checklist for every change:

1. Does it add a privileged role or key? If yes, stop — it needs an
   ADR and Boss approval.
2. Does it change a canonical encoding? If yes, update
   PROTOCOL_SPEC.md in the same change.
3. Does it add a dependency? If yes, update ADR-005 with the
   justification.
4. Does it touch the state machine? If yes, add or update tests
   proving determinism (same input → same state root).
5. Does it resolve an open question? If yes, move it from
   OPEN_QUESTIONS.md to DECISIONS.md with the evidence.

## Testing requirements

- Every state transition has a unit test (success and each failure
  mode). Every decoder has a roundtrip test and a rejection test
  (trailing bytes, truncation, over-long lengths).
- `cargo test --workspace` must pass before any change is reported
  as complete. No exceptions.
- Happy-path tests alone do not establish mainnet readiness
  (master plan §7.6, Phase 10).

## Disclosure

This repository is local-only in Phase 0 (no remote, no public
hosting). When it becomes public, a security contact and disclosure
procedure will be added here. Until then, do not publish keys,
seeds, or credentials in any issue, commit, or log.
