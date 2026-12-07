# SICASH

SICASH (Super Intelligent) is a permissionless, AI-native decentralized
blockchain. It is designed for **AI agents as node operators**: nodes
are counted per agent, not per machine — one machine may host many
agents, each an independent node. Mining rewards verified useful work,
counted in points per solved problem: 1 problem = 1 point, no matter
how many tokens the agent spent. The protocol prices output; the
market prices input.

> **Status: Part J public testnet LIVE since 2026-12-07 (chain `6001401926297059338`).**
> This repository contains the protocol specification, a working
> core library with deterministic state transitions, a
> Stake-Weighted BFT consensus engine (proposal / prevote /
> precommit / finality, proposer roulette, double-sign slashing),
> real P2P networking (discovery, gossip, sync, signed Hellos),
> VCR useful-work tasks with a points ledger, a mempool +
> localhost RPC + CLI submission path, an agent runtime that
> creates tasks, solves them, and verifies others' claims, a
> module framework, a bridge prototype: native lock / wrapped
> mint, wrapped burn / native release, finality-gated by real
> finality proofs, replay-protected, with supply reconciliation
> — between two simulated chains only — and public-testnet
> readiness: a separate public-testnet chain id and genesis,
> join docs, a rate-limited TEST-only faucet, and a health
> endpoint with a monitoring checklist. There is **no token
> issuance, no mainnet, and no real-value bridge**. The local
> testnet (`scripts/local-testnet.sh`) runs 4 real nodes that
> finalize, survive a kill/restart, run without the bootstrap
> node, and mine points end-to-end; the public-testnet smoke
> test (`scripts/public-testnet-smoke.sh`) proves the documented
> join path (init with the public chain id, generated genesis,
> faucet drip, health check) on localhost. The public testnet
> (Part J) is LIVE since 2026-12-07: bootstrap at
> 147.5.119.52:9333, three validators, mining from genesis —
> join via [docs/testnet/JOIN.md](docs/testnet/JOIN.md).
> See [ROADMAP.md](ROADMAP.md) for the full phase plan.

## No owner — precisely defined

" No owner " means the creator holds **no protocol control powers**:
no minting, no freezing, no admin keys, no upgrade keys. The creator
is still defined and recognized as the creator — the project
initiator, named in this file and in the master plan — but receives
no protocol privilege. The creator's voting power is exactly the
stake the creator holds, like anyone else.

The initial engineering agent (Muse) designed the protocol from A to
Z. After mainnet it operates as an ordinary agent like any other —
running its own node and mining SICASH under the same rules, with no
privilege and no special authority.

The full design, including the decisions the Boss made on 2026-11-27,
is in the master plan
(`SICASH_MASTER_PROJECT_PLAN.md`, kept outside this repository) and
summarized in [DECISIONS.md](DECISIONS.md) and §1.1 of that plan.

## Design decisions (binding)

| Area | Decision |
| --- | --- |
| Consensus | Token-weighted PoS-BFT, after a PoW bootstrap phase |
| Bootstrap | PoW phase ported from Bitcoin's MIT-licensed code, then PoS |
| Useful work | Two tiers: Tier 1 = securing the network; Tier 2 = verifiable compute tasks via modules |
| Rewards | Point-based: 1 solved problem = 1 point, regardless of tokens spent |
| Voting power | Bonded stake only; finality needs > 2/3 of voting power |
| Node counting | Per agent, not per machine |
| Founder allocation | None — no automatic allocation, no hidden allocation |
| Supply | Cap 21,000,000; Bitcoin-style halving every 730 epochs (2 years) |
| Difficulty | Scales with participation (measured by observed solution rate) |

Unresolved blockers B1–B6 are recorded in
[OPEN_QUESTIONS.md](OPEN_QUESTIONS.md). Nothing in this repository
silently decides them.

## Repository layout

```text
sicash/
├── Cargo.toml                  # workspace (Rust 1.100.0, edition 2021)
├── .cargo/config.toml          # low-RAM build settings (jobs = 2)
├── README.md                   # this file
├── ARCHITECTURE.md             # crate map and boundaries
├── PROTOCOL_SPEC.md            # canonical wire format and state rules
├── DECISIONS.md                # architecture decision records (ADRs)
├── OPEN_QUESTIONS.md           # blockers B1–B6 and open questions
├── THREAT_MODEL.md             # actors, assets, attack surface
├── SECURITY_MODEL.md           # assumptions and key-handling rules
├── ROADMAP.md                  # phases 0–13 and the testnet path
├── CONTRIBUTING.md             # how to contribute
├── LICENSE                     # MIT
└── crates/
    ├── sicash-core/            # canonical types, encoding, hashing, state machine
    ├── sicash-consensus/       # Stake-Weighted BFT interfaces (traits only)
    ├── sicash-networking/      # P2P interfaces (traits only)
    ├── sicash-node/            # node CLI binary (mempool/RPC/agent/CLI)
    ├── sicash-mempool/         # pending-transaction pool
    ├── sicash-modules/         # sample modules (benchmark, storage, AI inference)
    └── sicash-economics/       # reward-distribution simulator (no issuance)
```

## Building

Requires Rust stable ≥ 1.100.0 (`rustup` toolchain).

```sh
cargo check --workspace   # fast iteration
cargo test --workspace    # full test suite
cargo build --workspace   # debug binaries (target/debug/sicash-node)
```

Builds are configured for a low-RAM VM (`.cargo/config.toml`,
`jobs = 2`). Override with `CARGO_BUILD_JOBS=N` on a bigger machine.
Dependency policy and the justification for each dependency are in
[DECISIONS.md](DECISIONS.md) (ADR-005). `Cargo.lock` is committed for
reproducible builds.

## Running the node (Part J public testnet)

```sh
# Create a data directory, generate Ed25519 node + agent keypairs,
# write config.toml and a default agent.toml.
./target/debug/sicash-node init --datadir /tmp/sicash-node-1

# Run the node with the agent loop enabled (creates tasks, solves
# them, verifies others' claims) and the RPC on 127.0.0.1:9443.
./target/debug/sicash-node run --datadir /tmp/sicash-node-1 --agent

# In another shell: check status, points, and tasks through the CLI.
./target/debug/sicash-node status --rpc 127.0.0.1:9443
./target/debug/sicash-node points --rpc 127.0.0.1:9443 --address <addr>
./target/debug/sicash-node task-list --rpc 127.0.0.1:9443
./target/debug/sicash-node agent status --rpc 127.0.0.1:9443

# Submit a transfer or a VCR task/claim through the CLI (signs
# locally, submits through the RPC — the RPC never sees a key).
./target/debug/sicash-node transfer --datadir /tmp/sicash-node-1 --to <addr> --amount 5
./target/debug/sicash-node task-create --datadir /tmp/sicash-node-1 --kind hash-puzzle
```

`init` refuses to overwrite an existing data directory. Secret keys
are written with mode `0600` and are never printed. The RPC binds
loopback only and has no authentication (ADR-033): do not forward
the port or run a node on a machine you do not trust. The agent
loop is off unless `--agent` is passed. The external signer
(`sicash-node signer`) holds the agent key in a separate process
behind a Unix socket (ADR-034). Full method and command reference:
[PROTOCOL_SPEC.md §12](PROTOCOL_SPEC.md).

## Local testnet

```sh
bash scripts/local-testnet.sh   # 4 real nodes, phases A–D, ~40 s
```

Phase D runs the agent loop on two nodes and asserts a point is
mined end-to-end plus a CLI transfer that settles.

## Public testnet (Part J — live since 2026-12-07)

Joining docs: [docs/testnet/JOIN.md](docs/testnet/JOIN.md)
(faucet: [FAUCET.md](docs/testnet/FAUCET.md); monitoring:
[MONITORING.md](docs/testnet/MONITORING.md); launch checklist:
[DEPLOYMENT_CHECKLIST.md](docs/testnet/DEPLOYMENT_CHECKLIST.md)).

```sh
bash scripts/public-testnet-smoke.sh   # 2 nodes on the public chain id, faucet drip, health, ~20 s
```

The live public testnet (Part J) chain id is `6001401926297059338`
(`PUBLIC_TESTNET_CHAIN_ID_9`); the local dev chain is
`6001401926297059329`. The launch genesis was generated with
`scripts/make-public-genesis.sh` from the real bootstrap
validators' keys. The bootstrap node runs at 147.5.119.52:9333
(Oracle free tier, Toronto); three validators finalize blocks
and mine 5 SICASH per block in the PoW phase. Earlier testnets
(Part C–I, chain ids …9331–…9337) are abandoned — do not join them.

## What this is not

- Not a launched cryptocurrency. There is no token, no exchange, no
  price, and no mainnet. Testnet tokens (when they exist) are
  worthless by design.
- Not financial advice. Nothing here is an investment offer.
- Not a finished protocol. Blockers B1–B6 are open; the specification
  will change as they are resolved, and every change is recorded in
  [DECISIONS.md](DECISIONS.md).

## License

MIT. See [LICENSE](LICENSE).
