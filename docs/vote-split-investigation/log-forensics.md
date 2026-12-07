# Log forensics — SICASH Part D vote-split investigation

- **Chain:** Part D public testnet, chain id `6001401926297059332` (suffix `0x04`)
- **Investigator role:** log-forensics worker (read-only; no node/tunnel/service was restarted, stopped, or modified)
- **Investigation run:** 2026-12-02 ~05:23–05:27 UTC (12:23–12:27 +07)
- **Primary sources:** live `health`/`status`/`validator` RPC output on both nodes; bootstrap
  `journalctl -u sicash-node` (full day since 10:00 UTC 2026-12-01, 1,306 lines, plus the
  18:00 UTC window, 283 lines); VM node stdout `/tmp/vm-join-partd.log`; host
  `~/sicash-public-testnet/agent.log` (133 MB); process/CPU sampling; watchdog cron file
  and state file. Local copies of the journal windows are in `/tmp/bootstrap-journal-fullday.txt`
  and `/tmp/bootstrap-journal-1800.txt` (ephemeral; re-fetch from the host if needed).
- **Scope note:** times are UTC unless marked +07 (UTC+7). Journal timestamps have no year;
  all are 2026-12-01/02.

## 1. Current state (measured in this run)

Measured 2026-12-02 05:23:06 UTC and re-measured 05:26:20 UTC (12:26:20 +07). Both
measurements identical except the counters below.

| | VM node (127.0.0.1:9444) | Bootstrap (via tunnel 127.0.0.1:19443) |
|---|---|---|
| chain_id | 6001401926297059332 | 6001401926297059332 |
| height | 732 | 732 |
| state_root | `e03c7c12bad1fcee670f0a4f2b54b0e8ebaa0e458cd0c026f86c175f5e20f486` | identical |
| peers | 1 | 1 |
| mempool_txs | 0 | 0 |
| uptime_secs | 1,863 (05:23) / 2,055 (05:26) | 68,830 (05:23) / 69,022 (05:26) |
| seconds_since_last_block | 1,862 (05:23) / 2,054 (05:26) | 39,352 (05:23) / 39,544 (05:26) |
| healthy | false | false |
| mode / transition | pow (height 732/43200; bonded 4760/100000) | identical |
| node_id | `0e79429d…4611d3` | `e88c3715…8a9b3f` |
| address | `3df25131f05528041042dcb2acb9498f219f2b43393f604eb6fd4150c1e192b7` | `529228b3866afde0801eb411c12ae691c4cff04227bf209da2fe63b873932de3` |

Tunnels verified LISTENing before the bootstrap check (`ss -tlnp`):

```
LISTEN 127.0.0.1:19333  users:(("ssh",pid=1743,fd=6))
LISTEN 127.0.0.1:19443  users:(("ssh",pid=1744,fd=6))
LISTEN 127.0.0.1:9444   users:(("sicash-node",pid=8161,fd=4))
```

- Tunnel SSH processes 1743/1744 both started `Wed Dec 2 03:21:35 2026` (i.e. tunnels were
  rebuilt at 03:21:35 UTC / 10:21:35 +07; uptime 2h02m at 05:24 UTC).
- VM node process PID 8161 started `Wed Dec 2 04:52:04 2026` (11:52:04 +07), PPID 1,
  command `sicash-node run --datadir /home/hatch/workspace/sicash-vm-join` (no `--agent`).
- Bootstrap service PID 36823, `ActiveState=active`, `SubState=running`, started
  2026-12-01 10:15:59 UTC; host up 3 days 18:00, load 1.15/0.33/0.17, 2 CPUs.
- **Confirmed:** still stalled at height 732, both nodes agree on height and state_root,
  peers 1/1, **no fork**.
- Bootstrap `seconds_since_last_block` 39,544 s at 05:26:20 UTC = 10h 59m 04s → last block
  ≈ 18:27:16 UTC, matching the last finalized line (18:27:17, §3e). The bootstrap counter
  is real.
- **Measurement artifact (VM node):** the VM node's `seconds_since_last_block` (2,054)
  ≈ its `uptime_secs` (2,055) — the counter resets to process start, so it measures time
  since the last restart, NOT time since block 731. Consequence: the watchdog's
  ">600 s since last block" rule fires ~10 minutes after *every* VM restart regardless of
  chain state, which drives the restart loop (§5).

## 2. Quorum recomputation (measured on both RPCs, identical results)

`validator` output (VM RPC 127.0.0.1:9444, cross-checked on bootstrap RPC 127.0.0.1:19443
with identical values):

```
address: 3df25131f05528041042dcb2acb9498f219f2b43393f604eb6fd4150c1e192b7   (VM node)
pubkey: 39aae2833ae878f11d2947c31d7edd659663f5d6cf0753e7221d8bdcf11248d7
bonded_stake: 2425
status: bonded

address: 529228b3866afde0801eb411c12ae691c4cff04227bf209da2fe63b873932de3   (bootstrap)
pubkey: f008cddd2871e3fa1eb66228fb455945f2d0d2715f0e5a9cc104be110b7881b8
bonded_stake: 2335
status: bonded
```

`status` on both nodes: `bonded_stake_total: 4760`. Recomputation:

- Total bonded: 2,425 + 2,335 = **4,760** ✓ (matches `bonded_stake_total` on both nodes)
- VM share: 2,425 / 4,760 = **50.94%**; bootstrap share: 2,335 / 4,760 = **49.06%**
- 2/3 quorum: 4,760 × 2/3 = 3,173.33 → minimum integer stake for quorum = **3,174**
- VM alone 2,425 < 3,174; bootstrap alone 2,335 < 3,174 → **neither node can finalize alone;
  both nodes' votes are required for every block.**
- **Confirmed** as previously reported (4,760 / 2,425 / 2,335 / quorum 3,174).

## 3. Bootstrap journal forensics

Source: `journalctl -u sicash-node` on 147.5.119.52. Two windows pulled:
full day since 2026-12-01 10:00 UTC (**1,306 lines**) and stall window since 18:00 UTC
(**283 lines**, 18:02:07 → 04:52:03). Message-type census, full day:

| Message type (hashes normalised) | Count, full day | Count, stall window (≥18:00) |
|---|---|---|
| `finalized height=N hash=<HASH> state_root=<HASH>` | 732 | 30 (heights 702–731) |
| `dial 127.0.0.1:9334 failed: could not dial 127.0.0.1:9334: Connection refused (os error 111)` | 525 | 222 |
| `own proposal rejected: a different proposal (<HASH>) was already accepted for this round` | 31 | 31 |
| `own proposal rejected: timestamp: block timestamp 1796120187 is not after the median-time-past 1796120187` | 2 | 0 |
| Service start/stop, `SICASH node:`, `agent enabled:`, `RPC listening` lines | 9 | 0 |

No other message types exist in the journal. There are **zero** lines mentioning
prevote, precommit, vote, mining, or miner anywhere in the full-day journal.

### (a) "own proposal rejected: a different proposal … was already accepted" — 31×

Recount, stall window 18:00 UTC Dec 1 → 05:26 UTC Dec 2: **31 lines, first 18:40:11,
last 04:10:29.** All 31 name a **different proposal hash** (31 distinct hashes — verified
by `sort | uniq -c`, every hash count 1). First three and last three:

```
Dec 01 18:40:11 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (9aa9d18583ef8c310599c34df40019ad0ff4b44779095238200841873bba600a) was already accepted for this round
Dec 01 19:13:27 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (75e15d6ca66b33fbea78b7716a1ed5d0e761724eed42069812a7cad24852f323) was already accepted for this round
Dec 01 19:20:38 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (75c47852d4f861803cb1e60745b39ae15cc714a0398dedbc9815280a6bc40b3f) was already accepted for this round
...
Dec 02 03:23:34 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (57cb7ed15857c95caa4dd8cc7d64242795539d00bf6ca00fc2cd76e073151de2) was already accepted for this round
Dec 02 03:48:20 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (0a010027adfe273ffc45814bfc1c96b54e6371d0848bb77d586b408198ef4e8c) was already accepted for this round
Dec 02 04:10:29 sicash-bootstrap sicash-node[36823]: own proposal rejected: a different proposal (51f656519cd5b5f27e3c04d31ca632ba183a0bfba974fb49d7cf5a9f45c5bb38) was already accepted for this round
```

- **Zero such lines before the stall.** The first appears 18:40:11, ~13 min after the last
  finalized block. The pattern is stall-specific, not routine.
- Inter-arrival gaps (min): 33, 7, 33, 2, 12, 7, 4, 8, 8, 8, 6, 3, 4, 11, 6, 17, 6, 11, 5,
  23, 41, 7, 68, 2, 53, 31, 10, 85, 24, 22 (median ≈ 10 min; longest 85 min, 01:58→03:23).
- No proposal-rejection line after 04:10:29 — nothing at all in the journal after 04:52:03
  (§3, silence note).
- Reconciliation with the prior claim ("25× overnight" / "177× dial"): restricted to
  18:00–23:51 UTC Dec 1 (the prior measurement's apparent window) I count **23**
  different-proposal rejections and **154** dial failures. 23 + the 2 launch-time MTP
  "own proposal rejected" lines = **25** — i.e. the prior "25×" almost certainly counted
  all `own proposal rejected` lines including the 2 MTP ones. Cumulative dial failures
  reach **177 exactly at 00:42 UTC Dec 2** (07:42 +07). So the prior counts are consistent
  with slightly different windows/patterns, not contradictions. My full-window recount
  (18:00 UTC → 05:26 UTC) is **31 / 222**.

### (b) Dial / connection failures — 222× in the stall window (525× full day)

```
Dec 01 18:37:59 sicash-bootstrap sicash-node[36823]: dial 127.0.0.1:9334 failed: could not dial 127.0.0.1:9334: Connection refused (os error 111)
Dec 01 18:38:05 sicash-bootstrap sicash-node[36823]: dial 127.0.0.1:9334 failed: could not dial 127.0.0.1:9334: Connection refused (os error 111)
...
Dec 02 04:51:57 sicash-bootstrap sicash-node[36823]: dial 127.0.0.1:9334 failed: could not dial 127.0.0.1:9334: Connection refused (os error 111)
Dec 02 04:52:03 sicash-bootstrap sicash-node[36823]: dial 127.0.0.1:9334 failed: could not dial 127.0.0.1:9334: Connection refused (os error 111)
```

- All failures are identical: dial `127.0.0.1:9334` (the reverse-tunnel path to the VM
  node's P2P port), `Connection refused (os error 111)` — the VM node process (or its
  tunnel leg) was down at that instant. No other dial target or error string appears.
- Failures arrive in **bursts capped at 10 per minute** (e.g. 10 at 18:50 + 10 at 18:51;
  10 each at 21:03/21:04/21:05/21:06; 10 at 23:10 + 9 at 23:11; 10 at 00:41 + 5 at 00:42;
  10 at 03:21 + 5 at 03:29), suggesting a capped retry loop per redial cycle.
- Grouping failures ≤5 min apart into clusters: **41 clusters** in the stall window
  (first 18:37:59, last 04:51:57). This is an upper-bound proxy for VM-restart/tunnel-flap
  cycles, not a verified restart count (§6).
- **Dial bursts pre-date the stall and occurred during healthy operation:** 303 dial
  failures before 18:00 UTC, including 127 in the 10:00 hour (before the VM node had even
  joined — old PID 30002 dialing a not-yet-existing peer), bursts at 11:23–11:28 (37),
  13:51, 15:41–15:46 (53), 17:20, 17:47–17:51 (46). Finalization paused during those
  bursts and then resumed (see §3e gaps: 315 s at 11:28, 507 s at 15:48, 304 s at 17:52).
  Dial failures therefore mark restart/tunnel-flap cycles that the chain normally
  survives — they are not by themselves the stall cause.

### (c) Median-time-past rejections — 2×, launch-time only, NOT a stall factor

```
Dec 01 10:16:27 sicash-bootstrap sicash-node[36823]: own proposal rejected: timestamp: block timestamp 1796120187 is not after the median-time-past 1796120187
Dec 01 10:16:28 sicash-bootstrap sicash-node[36823]: own proposal rejected: timestamp: block timestamp 1796120187 is not after the median-time-past 1796120187
```

- Both at chain launch (service (re)started 10:15:59 UTC, height 0), timestamp exactly
  equal to MTP (1796120187 == 1796120187). **Zero MTP rejections in the stall window.**
- MTP is ruled out as a contributor to the 18:27 stall.

### (d) Other rejection reason strings — none

Exhaustive census of the full-day journal (§3 table) shows only the two rejection strings
above. No other rejection reason, no error, no warning, no panic, no OOM line exists in
the journal.

### (e) Last finalized block and first signs of trouble

Last finalized lines:

```
Dec 01 18:26:40 sicash-bootstrap sicash-node[36823]: finalized height=729 hash=a1f54f642a111089d2342cb94b9d9fa37c7e9e4971572dfd203d29bc831fd61d state_root=2a41f43f6d9cc5a42088cc4615963c955a127f676e8a362d90f31777b8493ee4
Dec 01 18:26:55 sicash-bootstrap sicash-node[36823]: finalized height=730 hash=04a5038f3975b8cd997463a65802fbd330bf99f9b7cb3318fd9a1fe30979c6f6 state_root=e78f8b30125ffd47f36f7dcb2452ec9df0a1b50b08bf5d88dcb57fdb04b3e98f
Dec 01 18:27:17 sicash-bootstrap sicash-node[36823]: finalized height=731 hash=3961b988b859c5dbb98634869ad20eb29bdb78ac1f138c8891c245bd8adf69c6 state_root=e03c7c12bad1fcee670f0a4f2b54b0e8ebaa0e458cd0c026f86c175f5e20f486
```

- **Last finalized block 731: 2026-12-01 18:27:17 UTC (2026-12-02 01:27:17 +07)**,
  hash `3961b988…`, state_root `e03c7c12…` — identical to the state_root both nodes
  report now. Confirmed as previously reported.
- The bootstrap's service was never restarted after launch (PID 36823 since 10:15:59 UTC;
  the two stop/start pairs at 10:13:42 and 10:15:57 UTC are launch-time only).
- Pre-stall finalization pauses that recovered (gaps >300 s between finalized lines,
  full day): 748 s before height 179 (10:38:57), 628 s before 198 (10:51:41), 661 s
  before 205 (11:04:05), 315 s before 261 (11:28:20), 342 s before 418 (13:19:11),
  390 s before 536 (15:16:48), 507 s before 566 (15:48:09), 391 s before 618 (16:33:15),
  637 s before 653 (17:20:23), 304 s before 692 (17:52:07), 365 s before 702 (18:02:07).
  54 gaps >120 s in total. The chain repeatedly stalled for 5–12 minutes during the day
  and always recovered — until 18:27.
- First stall evidence, in order: (1) last finalization 18:27:17; (2) **10 min 42 s of
  complete journal silence** (no lines of any kind 18:27:17–18:37:59); (3) first dial
  failure 18:37:59; (4) first proposal rejection 18:40:11. Note the stall began with
  silence *before* any dial failure — the peer did not drop first, as far as the journal
  shows.
- **Journal silence after the last restart:** zero journal lines after 04:52:03 UTC
  (re-checked at ~05:35 UTC — 33+ min of silence) while both nodes report peers 1 and
  height 732. In the current connected-but-stalled state the bootstrap logs nothing at
  all: no proposals, no rejections, no votes, no dial failures.

### (f) Bootstrap miner: idle vs active

- The journal contains **no miner/mining lines at all** — CPU is not visible in the
  journal, and no log line states miner state. (Per the task: stated, not inferred.)
- Process CPU (read-only `ps`, sampled 05:25–05:26 UTC): bootstrap PID 36823, 9h05m55s CPU
  over 19h09m42s elapsed = **47.4% lifetime average**; 10-second sample: 28 ticks/10 s
  = **~28% of one core right now**. This is NOT a RandomX miner at full tilt (a hashing
  miner would sit near 100% of a core — the VM node previously ran at ~93% of a core when
  mining), but the number cannot be attributed to mining: the bootstrap runs with
  `--agent` and its agent loop is spinning continuously (see below), which alone can
  account for a large share of that CPU.
- Host `agent.log` (133,891,875 bytes at 05:25 UTC) is the agent loop's audit log, not a
  consensus log: grep counts for `finalized` / `proposal` / `prevote|precommit` /
  `rejected` / `dial` / `mining|miner` are all **0**. Its entire content is one line
  repeated at ~10 lines/second, still live at the time of sampling:

```
ts=1796189114 agent=agent action=task_created detail=kind=hash-puzzle result=failed: mempool: unknown sender fdeeafd44569db793d372a0594144cd1e833abe402c608241c72c2ca9f5759f0: no account in state
```

  Growth measured: **+19,305 bytes in 10 s** (~1.9 KB/s). The bootstrap's agent is stuck
  in a failing loop creating hash-puzzle tasks with an unknown sender. This is a
  separate defect (agent misconfiguration), not evidence about the miner — but it means
  bootstrap CPU% cannot be used as miner-activity evidence.

## 4. VM node log forensics

### /tmp/vm-join-partd.log — current run only (5 lines)

The file is 574 bytes, mtime Dec 2 04:52, and contains **only the current run** (the
watchdog overwrites it on every restart with `> /tmp/vm-join-partd.log`). Full content:

```
RPC listening on 127.0.0.1:9444 (loopback only, no authentication — see ADR-033)
agent registered (loop off — start with --agent to run it): id=agent
replayed 732 finalized blocks; height 732, state root e03c7c12bad1fcee670f0a4f2b54b0e8ebaa0e458cd0c026f86c175f5e20f486
SICASH node: peer_id=0e79429dc50ad1c368bf0e6e0b57b4aa57f997716cf4bc70e4785652434611d3 address=3df25131f05528041042dcb2acb9498f219f2b43393f604eb6fd4150c1e192b7 listen=127.0.0.1:9334 chain_id=6001401926297059332 height=732
connected peer=e88c3715370034dbdccfd6effd270e29653ce04963def194952f5e999c8a9b3f
```

- Time coverage: **only since the 04:52:04 UTC restart**. All earlier runs' stdout is
  **lost** — every watchdog restart overwrites this file. No VM-side proposal, rejection,
  dial-failure, MTP, vote, or miner lines survive from the stall night.
- What it does prove for the current run: replayed 732 finalized blocks (heights 0–731)
  with the agreed root; connected to the bootstrap peer `e88c…` (the bootstrap's node_id).
  The VM node runs **without** `--agent` (agent loop off).
- `~/workspace/sicash-vm-join/status.json` (written 04:52):
  `{"height": 732, "state_root": "e03c7c12…", "finalized": 732, "peers": 0, "uptime_secs": 0}`.
  `"finalized": 732` is a **count** of finalized blocks (heights 0–731), consistent with
  the replay line — not a claim that height 732 is finalized. `peers: 0` / `uptime_secs: 0`
  is a stale at-startup snapshot (live health now reports peers 1).
- `~/workspace/sicash-vm-join/chain.log` (414,382 bytes, mtime Dec 1 18:27) is **binary
  block data, not a text log** (verified by inspection — `SICASH` record framing with
  binary hashes); `grep finaliz` returns nothing. Same on the host
  (`/home/ubuntu/sicash-public-testnet/chain.log`, 414,026 bytes, mtime Dec 1 18:27).
  Neither chain.log has been appended to since the stall — consistent with no new blocks.
- VM config (`config.toml`): `listen_addr = "127.0.0.1:9334"`,
  `bootstrap = "127.0.0.1:19333"`, `rpc_addr = "127.0.0.1:9444"`,
  `chain_id = 6001401926297059332`.

### VM miner activity

- VM node CPU: **41 s CPU over 33 min 34 s elapsed (~2.0% lifetime)**; 10-second sample
  at ~05:26 UTC: **16 ticks/10 s = ~16% of one core**. A RandomX miner at full tilt would
  be ~100% of a core (this node previously ran ~93% when mining). The VM miner is
  **mostly idle right now**, with brief activity bursts (consistent with a periodic
  re-prepare timer waking and hashing briefly, but that is inference from CPU shape, not
  a log line — no miner lines exist in any surviving VM log).
- Counter-evidence that mining *can* work on this machine: `/tmp/vm-mine-partd.log`
  (Dec 2 03:33 UTC) records a manual demo `mine` run — candidate height 733 (tip 732+1),
  RandomX, **nonce 864, hash `00548ec7…`, verified: true, in 29.65 s**. A valid height-733
  solution is findable; the demo by design does not submit it (`note: solution is NOT
  submitted — mine is a demo; the production mining path is run with mining enabled`).

### Watchdog restarts — what can and cannot be verified

- The watchdog cron (`sicash-partd-watchdog`, every 5 min) exists and is enabled; its
  state file `hidden_files/watchdog-state.txt` keeps only the **latest** check
  (`height: 732`, `checked_at: 1796188919` ≈ 05:21 UTC Dec 2). No restart history is
  recorded there.
- The claim "watchdog restarted the VM node 10+ times overnight" is **plausible but NOT
  directly verifiable from surviving records**: the per-run VM logs are overwritten, the
  state file keeps no history, and no cron run log was found (no `crontab` binary on this
  VM; no watchdog log file found under `~/workspace` or `/tmp`).
- Proxy evidence: **41 dial-failure clusters** in the stall window (§3b) and the current
  VM process start (04:52:04 UTC, immediately after the last dial failures at 04:51:57 /
  04:52:03). The cluster count is an upper bound — a cluster can also be a tunnel flap
  (the 03:20–03:21 cluster coincides with the tunnel rebuild at 03:21:35 UTC, not
  necessarily a node restart).

## 5. Timeline (UTC and +07)

| Time (UTC) | Time (+07) | Event (source) |
|---|---|---|
| Dec 1 10:13:42 | 17:13:42 | Bootstrap service stopped (launch sequence; 5 min CPU run ends) |
| Dec 1 10:14:20 | 17:14:20 | Bootstrap service started (PID 36158, height 0, listen 127.0.0.1:9333) |
| Dec 1 10:15:57–10:15:59 | 17:15:57–59 | Bootstrap service stopped and restarted (PID 36823, current process, listen 0.0.0.0:9333, height 0) |
| Dec 1 10:16:27–28 | 17:16:27–28 | The only 2 MTP rejections in the whole day (launch artifact; timestamp == MTP == 1796120187) |
| Dec 1 10:25–18:02 | 17:25–01:02 | Chain finalizes heights 0→731 with 11 pauses >300 s (longest 748 s before height 179) and repeated dial-failure bursts; every pause recovered |
| Dec 1 17:47–17:51 | Dec 2 00:47–00:51 | Dial burst (46 failures); finalization pauses 304 s; height 692 finalized 17:52:07 |
| Dec 1 18:02:07 | Dec 2 01:02:07 | Height 702 finalized (last pause before the stall ends: 365 s gap) |
| Dec 1 18:27:17 | Dec 2 01:27:17 | **Last finalized block: height 731**, hash `3961b988…`, state_root `e03c7c12…` |
| Dec 1 18:27:17–18:37:59 | 01:27:17–01:37:59 | **10 min 42 s of complete journal silence** — no lines of any kind |
| Dec 1 18:37:59 | Dec 2 01:37:59 | First dial failure (bootstrap cannot reach VM node 127.0.0.1:9334, connection refused) |
| Dec 1 18:40:11 | Dec 2 01:40:11 | **First "own proposal rejected: a different proposal … already accepted"** (hash `9aa9d185…`) |
| Dec 1 18:50–04:52 | 01:50–11:52 | 30 further proposal rejections (median spacing ~10 min, max 85 min) and 41 dial-failure clusters; no finalization; pattern repeats all night |
| Dec 2 03:21:35 | 10:21:35 | SSH tunnels 19333/19443 rebuilt (tunnel PIDs 1743/1744 start; coincides with dial cluster 03:20–03:21) |
| Dec 2 03:33 | 10:33 | Manual demo `mine` on VM solves a valid height-733 candidate (nonce 864, verified true, 29.65 s; not submitted by design) |
| Dec 2 04:10:29 | 11:10:29 | **Last proposal-rejection line in the journal** (hash `51f65651…`) |
| Dec 2 04:51:57, 04:52:03 | 11:51:57, 11:52:03 | Last dial failures (VM node down during restart) |
| Dec 2 04:52:04 | 11:52:04 | **VM node restarted** (current PID 8161); replays 732 blocks, connects to bootstrap peer `e88c…` |
| Dec 2 04:52:03–05:35+ | 11:52:03–12:35+ | **Bootstrap journal totally silent** (zero lines for 33+ min) while both nodes report peers 1, height 732 |
| Dec 2 05:23 / 05:26 | 12:23 / 12:26 | This investigation's health checks: both nodes height 732, same root, peers 1, healthy false |

Events that **cannot** be pinned down from the logs (see §7): the exact time of each
watchdog restart overnight (only the 04:52:04 one is directly evidenced, plus the
03:21:35 tunnel rebuild); when the VM node disconnected/reconnected in each cycle (the
bootstrap never logs peer connect/disconnect; the VM's per-run logs are overwritten);
and when each node's miner was active vs idle (no miner lines anywhere).

## 6. Vote logging — prevote / precommit activity

**Neither node's logs record prevote/precommit votes at all.**

- Full-day bootstrap journal (1,306 lines): **0** matches for `prevote`, `precommit`,
  or `vote` (case-insensitive).
- VM node stdout (`/tmp/vm-join-partd.log`, current run only): **0** matches; its 5 lines
  are startup/replay/connect only.
- Host `agent.log` (133 MB): **0** matches; it contains only the agent-loop
  `task_created … failed: mempool: unknown sender …` spam.
- The node's only consensus-related log lines are `finalized …` and
  `own proposal rejected: …`. There is no log line for: a proposal being made, a proposal
  being accepted, a vote being cast or received, a vote count, a round number, or a
  quorum check.

**Consequence:** the vote-split hypothesis is **only inferable, not directly observable**,
from these logs. What the logs prove is that both nodes repeatedly produce *competing
proposals* for the same round (each rejection means the bootstrap had already accepted a
different proposal — i.e. the peer's — before its own proposal was evaluated), and that
no proposal ever reaches finalization. They do **not** show who voted for which proposal,
how many votes each proposal got, or whether votes were cast at all.

## 7. Verdicts per evidence item (for the vote-split hypothesis)

| Evidence | Verdict | Why |
|---|---|---|
| 31 "different proposal already accepted" rejections, all stall-specific, each with a distinct proposal hash | **Supports** | Proves repeated competing proposals for the same round (height 732) from both nodes, and that no round ever finalizes. Zero such lines before 18:27 — the signature appears exactly with the stall. |
| Quorum math: 2,425 + 2,335 = 4,760; threshold 3,174; neither node alone suffices | **Supports (necessary condition)** | With both nodes proposing different blocks, each block can attract at most its proposer's ~51% / ~49% — below the 66.7% quorum — so a split deterministically blocks finalization. But this is arithmetic, not a log observation of actual votes. |
| No prevote/precommit lines in any log | **Neutral (limits the claim)** | Vote-split is inferred from proposal collisions, not observed in votes. The logs cannot distinguish "both voted for their own block" from "one/both never voted" or "votes were lost". |
| MTP rejections (2×, launch-time only) | **Contradicts** as a stall factor | Zero MTP rejections in the stall window; the only 2 are a genesis-time artifact (timestamp == MTP). MTP did not cause this stall. |
| Dial failures (222× stall window, 525× day) | **Neutral** | Bursts occurred all day during healthy operation and coincided with pauses that recovered (11:23, 15:41, 17:47 bursts). They mark restart/tunnel-flap cycles, not the stall cause. The stall itself began with 10m42s of silence *before* the first dial failure. |
| Pre-stall pauses >300 s (11×, all recovered) | **Neutral-to-supporting** | The chain repeatedly stalled 5–12 min during the day and recovered; 18:27 follows the same pattern but never recovered. Consistent with a flaky liveness mechanism that finally wedged, rather than a sudden new failure mode. |
| No fork (both nodes height 732, identical root `e03c7c12…`) | **Contradicts fork; neutral on vote-split** | Rules out a chain split / divergent state. Both nodes agree on the finalized prefix; they disagree (by inference) only on the next block. |
| VM miner mostly idle (2% lifetime CPU, 16% in 10 s sample); bootstrap CPU 28–47% but confounded by agent-loop spam | **Neutral (contributing factor not ruled out)** | Proposals *are* being produced (rejections prove it), so miner-idle is not the sole cause — the blockage is at finalization, not proposal generation. But rounds are infrequent (median 10 min between rejections; 33+ min of total silence now), consistent with miners mostly idle between rounds. Miner-idle likely aggravates; vote-split explains why rounds never finalize. |
| Bootstrap agent loop spinning (~10 failed task creations/s, agent.log +19 KB/10 s, 133 MB) | **Neutral (separate defect)** | A runaway failing agent loop; no link to consensus in the logs. It does, however, invalidate bootstrap CPU% as miner-activity evidence. |
| Journal silence after 04:52:03 while connected | **Supports (weakly)** | After the last restart the nodes are connected (peers 1/1) yet nothing is logged for 33+ min — no new proposal round has produced even a rejection. Either rounds have stopped (both miners idle) or rounds are in progress with no loggable event — both are consistent with a wedged vote that emits no log lines. |
| Demo mine solves valid height-733 candidate (03:33 UTC, nonce 864, verified true) | **Contradicts pure miner failure** | The VM machine can find a valid RandomX solution for height 733 in ~30 s. The production path's failure to finalize is therefore not "cannot mine". |

**Overall assessment:** the logs support the vote-split hypothesis as the *blocking
mechanism* (competing proposals, no finalization, quorum arithmetic makes a split fatal)
and rule out MTP and fork as causes, but they **cannot prove the vote split itself** —
no vote is ever logged. The evidence is equally consistent with "both nodes vote for
their own proposal" and with "one or both nodes stop voting after accepting a proposal".
Distinguishing those needs vote-level logging or instrumentation (see §8).

## 8. Could NOT verify (and what would be needed)

1. **Exact watchdog restart count / times overnight ("10+ restarts").** Per-run VM logs
   are overwritten on each restart; the watchdog state file keeps only the last check;
   no cron run log was found. *Needed:* a persistent watchdog run log (append, don't
   overwrite), or VM node logs rotated per run instead of truncated.
2. **VM-side proposal/rejection/vote history.** `/tmp/vm-join-partd.log` covers only the
   current run (since 04:52:04 UTC). *Needed:* per-run rotated VM logs, or journal-style
   persistence on the VM.
3. **Whether either node actually cast prevotes/precommits, for which proposal, and vote
   counts per round.** No vote is logged anywhere. *Needed:* consensus vote logging
   (round, proposal hash, voter, vote type) in the node, or a debug RPC exposing current
   round vote state.
4. **Which node's proposal was "already accepted" in each of the 31 rejections** (i.e.
   did the bootstrap accept the VM node's proposal every time, or vice versa?). The
   rejection line names the accepted proposal's hash but not its proposer. *Needed:*
   proposer identity in the rejection line, or the ability to map proposal hash →
   proposer (e.g. compare against the VM node's proposal hashes — which are not logged).
5. **Miner idle vs active per node over the night.** No miner lines in any log; CPU%
   is confounded (bootstrap agent-loop spam) or sampled only now (VM 16% in 10 s).
   *Needed:* miner job-issue/solve log lines with timestamps, or periodic miner-status
   in the health output.
6. **Exact disconnect/reconnect times of the VM↔bootstrap peer link overnight.** The
   bootstrap never logs peer connect/disconnect; the VM's connect line exists only for
   the current run. *Needed:* peer connect/disconnect logging on either node.
7. **Why the journal goes totally silent after 04:52:03 while connected.** No log line
   distinguishes "no proposal round in progress" from "round in progress, awaiting
   votes". *Needed:* periodic consensus-state logging (current round, accepted proposal,
   votes so far) or a debug RPC for it.
8. **Bootstrap CPU attribution (mining vs agent loop).** Lifetime 47.4% / current ~28%
   of one core, but the agent loop's ~10 failed task creations/s accounts for an
   unknown share. *Needed:* per-thread CPU or miner-only counters.
9. **The prior "25× / 177×" counts** were not reproduced exactly for a single window,
   but were reconciled: 23 different-proposal rejections + 2 MTP lines = 25 through
   23:51 UTC Dec 1, and dial failures reach 177 cumulatively at 00:42 UTC Dec 2
   (§3a). No discrepancy remains once the counting pattern/window is accounted for.
10. **Whether the VM node's `seconds_since_last_block` resetting on restart is
    intended.** Observed: it equals uptime (2,054 ≈ 2,055 s). It makes the watchdog
    restart the node ~10 min after every restart. *Needed:* a code-level check of what
    the field measures (node start vs last finalized block time) — log forensics alone
    cannot settle intent.

## Appendix — commands run (read-only)

- `ss -tlnp | grep -E "19333|19443"`; `sicash-node health/status/validator --rpc
  127.0.0.1:9444` and `--rpc 127.0.0.1:19443` (Part D binary
  `/home/hatch/workspace/sicash-partd-binary/sicash-node`); `account` for both addresses.
- Host (SSH, read-only): `journalctl -u sicash-node --since "2026-12-01 10:00:00 UTC"`,
  `systemctl show sicash-node`, `ps -o pid,etime,time,%cpu,rsz,cmd -p 36823`,
  `stat`/`tail`/`grep -c` on `agent.log`; `ls -l` of both datadirs.
- Local: `cat /tmp/vm-join-partd.log`, `cat /tmp/vm-mine-partd.log`,
  `ps -o pid,lstart,etime,cmd`, `/proc/8161/stat` 10 s CPU sample, `grep`/`awk` counts
  on the fetched journal copies, `cat` of the watchdog cron file and state file.
- Nothing was restarted, stopped, edited, or disabled. The watchdog cron was left alone.
