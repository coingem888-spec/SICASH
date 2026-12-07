# ADR DRAFT (Phase 11, Worker E) — Hello carries chain_id

- **Status:** DRAFT for the coordinator / Boss. Not decided, not
  implemented. The coordinator numbers and merges it if accepted.
- **Context:** the recovery exercise (Phase 11, Worker E,
  `docs/phase11/e/evidence.md`, scenario A) started a node with
  a different chain id (same validators/funds, only the
  `chain_id` line of the genesis differs) and dialed the
  network. The node **peered successfully** (`status` showed
  `peers: 1` on the wrong-chain node, `peers: 4` on the
  bootstrap node) because the Hello carries peer id, listen
  address, and `protocol_version` — but no chain id. Rejection
  happened only later, at consensus: the wrong-chain node's
  proposals were silently dropped by the majority
  (`WrongChainId` in `validate_proposal_block`, no log line),
  and its sync attempts failed 468–584 times in ~30 s with
  `sync block rejected: finality proof: bad precommit
  signature: signature does not verify` — a signature error
  caused by chain-bound vote signatures, not by any signature
  attack. The network itself was never at risk (main net kept
  finalizing, wrong node stayed at height 0), but the
  diagnosability is poor: an operator reading either side's
  logs sees peering success plus a misleading signature error,
  and nothing that says "wrong chain".
- **Proposed decision:** add `chain_id: u64` to the Hello,
  covered by the Hello signature (same pattern as
  `protocol_version`, ADR-049/ADR-056), and reject a Hello
  whose chain id differs at the handshake, with an explicit
  log line on both sides (`unsupported chain id {got},
  this node is on {expected}`). A wrong-chain node then never
  peers, never spams sync requests, and the reason is visible.
- **Alternatives considered:**
  - *Log only (no wire change):* cheaper; see the companion
    draft `draft-log-version-and-chain-rejections.md`. It
    fixes the operator's confusion but leaves the wrong-chain
    peer connected and retrying sync forever.
  - *Keep the current behaviour and document the symptom:*
    zero code change; the checklist would record that
    repeated `sync block rejected: finality proof: bad
    precommit signature` on a joining node means "wrong
    genesis", not an attack. Acceptable as a stopgap, not as
    the end state — a silent wrong-chain peer is still a
    standing footgun for the launch operator.
  - *Reject at the TLS layer (chain id in the certificate):*
    rejected — the certificate is the node key (ADR-049);
    overloading it with chain identity couples network
    identity to chain identity and complicates key reuse
    across chains (an operator running nodes on two chains
    with one key would need two certificates).
- **Consequences / verification:**
  - Wire change: the Hello encoding gains one field. Old
    decoders reject the new Hello (trailing bytes) — a clean
    wire break of the same kind ADR-056 already records for
    the header version field. Any version-2 work must decide
    whether this rides with it.
  - The `PROTOCOL_VERSION` semantics are unchanged (version
    distinguishes rule sets; chain id distinguishes chains);
    this only makes the chain-id check happen at the
    handshake instead of at the first proposal/sync.
  - Verification: extend the live exercise (scenario A) so
    the wrong-chain node shows `peers: 0` and both logs carry
    the explicit chain-id rejection line; extend the
    networking suite with a wrong-chain-id Hello test beside
    `wrong_protocol_version_hello_is_rejected`.
- **Open:** whether the chain id in the Hello is enough, or
  whether the same treatment is wanted for the
  `SyncRequest`/`SyncResponse` path (a peer serving blocks to
  a foreign-chain requester currently answers with blocks
  the requester cannot use — harmless, but wasted work).
