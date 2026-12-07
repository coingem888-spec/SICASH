# ADR DRAFT (Phase 11, Worker E) — Log version and chain-id rejections on both sides

- **Status:** DRAFT for the coordinator / Boss. Not decided, not
  implemented. Observability only — no wire change, no
  consensus change. The coordinator numbers and merges it if
  accepted.
- **Context:** the recovery exercise (Phase 11, Worker E,
  `docs/phase11/e/evidence.md`) found three silent or
  misleading rejection paths:
  1. **Wrong chain id, proposal path:** `validate_proposal_block`
     returns `WrongChainId`, and the receiving node drops the
     proposal silently (`handle_inbound`, Proposal arm: no log
     line on rejection). The majority side recorded **zero**
     lines about the wrong-chain peer in either exercise run.
  2. **Wrong chain id, sync path:** the joining node logs
     `sync block rejected: finality proof: bad precommit
     signature` 468–584 times in ~30 s. The cause is the
     chain id (vote signatures are chain-bound), but the
     message says "signature" — an operator would chase a
     key/signature problem, not a genesis problem.
  3. **Wrong protocol version, handshake path:** a v2 node
     dialing the v1 network was rejected (correct behaviour:
     v2 height stayed 0, v1 net finalized 66 → 88), but the
     v1 side logged **nothing** (zero `hello`/`protocol
     version` lines) and the v2 side logged only `dial ...
     failed: bad hello: I/O error: peer closed connection
     without sending TLS close_notify` — a generic TLS EOF
     that looks like a certificate/transport failure, not a
     version mismatch. The `check_protocol_version` error
     string (`unsupported protocol version {got} (this node
     speaks {expected})`) never reaches either node's log.
- **Proposed decision:**
  - Log every proposal rejection with its reason at warn
    level on the receiving node (at minimum
    `WrongChainId` and `WrongProtocolVersion`; the other
    variants are already cheap to include once the line
    exists). Rate-limit the line per peer so a Byzantine
    peer cannot flood the log (the wrong-chain node in the
    exercise generated hundreds of sync attempts in 30 s;
    an unbounded warn per attempt would be its own problem).
  - Surface the handshake rejection reason to the dialing
    side: when the server closes on a version/chain
    mismatch, the error the dialer reports should name the
    mismatch instead of only the TLS EOF. If the reason
    cannot be carried over the closing connection, log it on
    the server side at warn level (peer id + reason) so at
    least one side of the exchange records why.
  - Distinguish the sync-path failure cause: when
    `verify_finality_proof` fails, the log should include
    the chain id the proof was checked against, so a wrong-
    genesis joiner is recognizable (`... chain_id {expected},
    proof for another chain?` is enough — no new check, just
    context in the existing message).
- **Alternatives considered:**
  - *Do nothing; document the symptoms in the checklist:*
    zero code change (the checklist fix is proposed
    separately in the evidence file). Acceptable as a
    stopgap; leaves the launch operator diagnosing a TLS
    error for a version problem and a signature error for a
    chain problem.
  - *Only the server-side log line:* fixes the version case
    (one side records the reason) but not the chain-id
    proposal case, where the receiving side is the only
    witness.
- **Consequences / verification:**
  - Log volume: rate-limiting is part of the decision, not
    an afterthought — a test should assert that 100
    wrong-chain proposals from one peer produce a bounded
    number of lines.
  - Verification: re-run the live exercise (scenarios A and
    C) and assert the explicit reason lines appear in the
    expected logs; assert the v2 dialer's error names the
    version mismatch.
- **Open:** the exact rate-limit (per peer per N seconds) is
  an implementation choice; the log level (warn vs info) is
  the coordinator's call.
