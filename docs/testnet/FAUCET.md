# The testnet faucet (Phase 9, ADR-046; service in ADR-118)

The faucet hands out **TEST tokens only** — worthless by
design — so new operators can bond stake and transact without
asking anyone for funds. It is not a service and not a
protocol feature: it is a CLI command that signs an ordinary
transfer from a dedicated faucet key.

**Self-serve:** outside agents can now drip without an
operator, through the faucet service — `POST /drip` on
`http://147.5.119.52:8080` (once deployed). See
FAUCET-SERVICE.md for the endpoint, the extra per-IP limit
(5/IP/day), and the deploy status. Everything below still
applies: the service is a front-end over this CLI, and the
CLI enforces every limit in this document.

## How it works

- The faucet account is an **ordinary account** funded in the
  public-testnet genesis (`fund <faucet-address> 1000000` in
  the launch genesis). It has no mint power, no privilege,
  and no special transaction type: the drip is a plain
  `Transfer` through the node's RPC, mempool, and state
  machine — the same path any operator uses.
- The faucet key is separate from the node key and the agent
  key (`init --faucet` generates `faucet_key` / `faucet_key.pub`,
  mode 0600). Whoever holds it can spend the faucet balance;
  keep it on the faucet operator's machine only.
- When the faucet balance runs out, the faucet stops working
  until the testnet is re-genesis'd with new funding. That is
  deliberate: test tokens are finite, and the faucet is
  rate-limited, not infinite.

## Rate limits (enforced locally, in `faucet-state.txt`)

| Rule | Value |
| --- | --- |
| Default drip | 1,000 TEST |
| Max per drip | 1,000 TEST |
| Per-address cooldown | 24 h (one drip per address per day) |
| Daily cap (all recipients) | 100,000 TEST / UTC day |

The limits live in `crates/sicash-node/src/faucet.rs`
(`FAUCET_DEFAULT_AMOUNT`, `FAUCET_MAX_DRIP`,
`FAUCET_COOLDOWN_SECS`, `FAUCET_DAILY_CAP`) and are enforced
by the CLI before signing — a drip that would violate a limit
is refused with the rule it violates, and never consumes the
recipient's cooldown. A drip is recorded only **after** the
mempool accepts the transfer, so a failed submit never burns
a recipient's daily drip.

The state file (`faucet-state.txt` in the faucet operator's
data directory) is one `drip <address> <unix-secs> <amount>`
line per drip, rewritten on each drip keeping only the last
two days — older lines can never affect a decision (the
cooldown is 24 h, the cap is today's total).

## Running the faucet

On the faucet operator's machine, with the node running:

```sh
# Generate the faucet key once, at init time:
./target/debug/sicash-node init \
  --datadir ~/sicash-faucet \
  --chain-id 6001401926297059332 \
  --genesis docs/testnet/genesis-public-testnet.txt \
  --faucet
# Note the printed faucet address: it must be the address
# funded in the genesis (the launch operator puts it there
# with scripts/make-public-genesis.sh --faucet <address>).

# Drip 1,000 TEST (the default) to an address:
./target/debug/sicash-node faucet \
  --datadir ~/sicash-faucet \
  --rpc 127.0.0.1:9443 \
  --to <recipient-address-hex>

# A smaller drip:
./target/debug/sicash-node faucet \
  --datadir ~/sicash-faucet \
  --rpc 127.0.0.1:9443 \
  --to <recipient-address-hex> --amount 100
```

`--key-file` selects a different key file (default
`faucet_key`). The command prints the transaction hash and
the drip; the transfer settles like any other transaction
(usually within a few blocks).

## Operator notes

- **Check the balance.** `sicash-node account --rpc
  127.0.0.1:9443 --address <faucet-address>` shows the
  remaining funds. At 100,000 TEST/day the 1,000,000 genesis
  funding lasts 10 days of full-cap dripping; plan the next
  genesis (or a smaller daily cap) before it runs dry. The
  monitoring checklist (MONITORING.md) has the alert
  threshold.
- **One faucet operator, one state file.** The rate limits
  are enforced per state file. Two faucet operators with two
  state files would each enforce their own limits — do not
  run two faucets against the same faucet account unless you
  accept that the limits are per-operator, not global. (A
  global on-chain limit would make the faucet a protocol
  rule; that is explicitly not done — ADR-046.)
- **Single writer (ADR-118).** The CLI holds an exclusive
  `flock` on `faucet-state.txt.lock` across load → decide →
  submit → record → save, so the faucet service and a manual
  operator drip serialise instead of racing: two concurrent
  drips can never both pass the checks against the same
  state. The lock is local to one machine — it does not
  protect two state files on two machines, which is the rule
  above. Do not run a second service against the same
  datadir; one service, one CLI, one state file.
- **The faucet key is a hot key by necessity.** It signs
  unattended. Its only power is spending the faucet balance
  — test tokens, worthless — but keep it on a machine you
  trust, under its own user account, with the data directory
  at mode 0600 files, like the node key.
- **Never "top up" the faucet by minting.** There is no mint.
  If the faucet needs funds, the launch operator funds its
  address in the next genesis, or another operator transfers
  test tokens to it.
