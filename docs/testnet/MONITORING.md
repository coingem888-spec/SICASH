# Monitoring the public testnet (Phase 9, ADR-048)

## What to watch

Every node exposes the same health information two ways —
pick whichever fits your setup:

1. **RPC `health`** (loopback only, like the rest of the
   operator RPC):
   ```sh
   ./target/debug/sicash-node health --rpc 127.0.0.1:9443
   ```
   Returns `chain_id`, `height`, `state_root`, `epoch`,
   `peers`, `mempool_txs`, `uptime_secs`,
   `seconds_since_last_block`, `healthy`, `node_id`,
   `listen_addr`. `healthy` is true when a block finalized
   within the last 120 s.
2. **`status.json`** in the data directory (rewritten
   atomically after every finalized height):
   `{"height": N, "state_root": "<hex>", "finalized": N,
   "peers": P, "uptime_secs": S}`. Poll the file if you do
   not want an HTTP call; it carries no `healthy` flag —
   compute it yourself from the height's movement (see the
   thresholds below).

All fields are **local observations of one node**. Height and
state root are comparable across nodes (equal height + equal
state root = same chain); everything else is per-node.

## Checklist (operator's daily pass)

- [ ] Every bootstrap validator's `health` reports
      `healthy: true` (a block within the last 120 s).
- [ ] All nodes you run agree on height and state root
      (compare `status` output across nodes).
- [ ] No node's peer count has been 0 for more than 10
      minutes (a node with no peers is partitioned — check
      its bootstrap list and its firewall).
- [ ] Mempool size is small (tens of transactions, not
      thousands). A mempool that grows without bound means
      transactions are submitted faster than blocks include
      them — check whether blocks are finalizing at all.
- [ ] Faucet balance (see FAUCET.md) is above 10% of its
      genesis funding; if below, plan the next genesis or
      stop advertising the faucet.
- [ ] Faucet service answers `GET /health` on port 8080
      (ADR-118): `curl -s http://127.0.0.1:8080/health` on
      the host (and from outside, once the OCI ingress rule
      exists). If it does not answer, check `systemctl status
      faucet-server` and `journalctl -u faucet-server -n 50`
      — the CLI still works manually (FAUCET.md), so a dead
      service is a degraded faucet, not a chain incident.
- [ ] Drips today are sane: count today's `drip` lines in
      `/home/ubuntu/sicash-partj-bootstrap/faucet-state.txt`
      (at most 100/day by the cap). A day that hits the cap
      early, or many drips from one IP (`journalctl -u
      faucet-server --since today | grep ': ok ' | cut -d' '
      -f3 | sort | uniq -c | sort -nr | head`), means the
      faucet is being drained — see FAUCET-SERVICE.md.
- [ ] Disk: `chain.log` grows with every finalized block.
      Alert at 80% disk full; the log is append-only and
      never pruned in Phase 9 (pruning is Phase 10 work,
      Q-16(b)).
- [ ] Node uptime: a node that restarted recently replayed
      its `chain.log` — check the startup line ("replayed N
      finalized blocks") and that the height caught up.
- [ ] Spot-check a known transaction lands where expected
      (ADR-120): `sicash-node tx --rpc 127.0.0.1:9443 --hash
      <tx-hash>` reports `status: finalized` with the block
      height/hash; `sicash-node block --height <n>` lists
      that block's transaction hashes. `pending` is
      node-local (no mempool gossip, ADR-036) — ask the node
      the transaction was submitted to.

## Alert thresholds

| Signal | Threshold | Meaning |
| --- | --- | --- |
| `seconds_since_last_block` | > 120 s (`healthy: false`) | The chain is stalled from this node's view. If all nodes report it, the validator set is down or partitioned; if one node reports it, that node is partitioned. |
| `peers` | 0 for > 10 min | Partitioned or misconfigured bootstrap. Check `config.toml` `bootstrap`, the firewall, and whether the bootstrap peers are up. |
| State-root disagreement | any, at equal height | **Stop and investigate.** Two nodes at the same height with different state roots have diverged — a consensus or determinism bug, not a network hiccup. Preserve both nodes' `chain.log` files before restarting anything. |
| Height lag | > 20 heights behind the fastest node for > 5 min | The node is not syncing (sync requests failing, or a bad finality proof being rejected — check the node log for `rejected finalized block`). |
| Mempool | > 1,000 txs or > 1 MiB for > 10 min | Submissions outpace inclusion; check block production. (The mempool caps at its configured limits — ADR-032 — so this is a symptom, not a crash risk.) |
| Faucet balance | < 10% of genesis funding | Plan the next genesis funding round; see FAUCET.md. |
| Faucet service `/health` | no answer for > 10 min | `systemctl status faucet-server`; `journalctl -u faucet-server -n 50`. The CLI still drips manually — degraded faucet, not a chain incident. If the service is down AND the CLI fails, check the node RPC (127.0.0.1:9443) first. |
| Faucet drips today | at the 100/day cap, or one IP at its 5/day limit repeatedly | Possible drain: check the balance and the per-IP counts in `journalctl -u faucet-server`; see FAUCET-SERVICE.md §Abuse. |
| Disk | > 80% full | `chain.log` growth. Archive or move the data directory; do not delete the log of a running node. |

## What the health flag does NOT mean

- `healthy: true` does not mean the node is a validator, is
  earning, or is on the canonical chain — only that it
  finalized a block recently. A partitioned minority that
  keeps finalizing among itself would report healthy while
  being on a fork. Cross-check height and state root with
  other operators.
- `healthy: false` on a node with no bonded stake and no
  peers is expected: a lone non-validator node cannot
  finalize alone. It means "stalled", not "broken".
- The 120 s threshold is a monitoring convention, not a
  consensus rule. No node behaviour changes at 120 s, and
  the threshold is not voted on or enforced by the chain.

## Incident notes

- If two nodes disagree on the state root, **do not restart
  either one first**: copy both data directories aside
  (`chain.log` is the evidence), then report the heights,
  roots, and logs to the launch operator. A restart replays
  the same log and lands on the same root — the evidence
  survives a restart, but a re-init does not.
- If the whole validator set is down, the chain halts (no
  finality below the quorum). Recovery is: restart the
  validators; they resume from `chain.log` and continue
  from the last finalized height. There is no manual
  "unhalt" step in Phase 9, and no operator key that can
  force a block — that would be a central control, which
  the design forbids.
