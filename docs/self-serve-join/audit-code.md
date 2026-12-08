# Audit code — SICASH self-serve join (đào-trước-bond-sau vs faucet service)

- Repo: `~/workspace/sicash`, branch `master`, HEAD `b4f9251` ("Add real Part J genesis.txt for joiners; bootstrap.txt points at it").
- Chain live: Part J, chain id `6001401926297059338` (`docs/testnet/bootstrap.txt`, `docs/testnet/genesis.txt:6`).
- Ngày audit: 2026-12-08. Phương pháp: CHỈ ĐỌC — đọc code + SSH host chỉ-đọc, không sửa/build/chạy node/restart/push.
- Faucet Part J: địa chỉ `222b4d2b8d62eff13c8fe09b6aa257ead19a0f37cbda727c242c819d9b9ed98d`, funded 1.000.000 trong genesis (`docs/testnet/genesis.txt:9`); sau 3 drip đã ghi trong state file trên host thì còn 997.000 (xem (e)).

---

## (a) Node chưa bond có đào được và nhận reward 5/block không?

### A1. Proposer selection: roulette theo stake — nhưng ở PoW mode thì KHÔNG áp dụng

- Bình thường (PoS): roulette stake-weighted, proposer duy nhất mỗi (height, round):
  `crates/sicash-consensus/src/validator_set.rs:11-17` — "Proposer selection is a deterministic stake-weighted roulette: the seed is `SHA-256(b"sicash-proposer-v1" || chain_id || height || round)` … the proposer is the first validator … whose cumulative stake exceeds the target."
  `validator_set.rs:178-183` — `proposer_for()` trả `None` khi set rỗng / tổng power = 0.
- Ngoại lệ PoW (Phase 13, contract §5), ghi ngay đầu engine:
  `crates/sicash-consensus/src/engine.rs:10-16` — "in PoW mining mode the designated-proposer check is SKIPPED — any proposer with a valid PoW solution (correct DAA target + RandomX verification, checked on receipt) is accepted, all rounds; in PoS mode the rule above is unchanged".
- `engine.rs:1265-1330` (`on_proposal`): nhánh round-jump và current-round đều chỉ kiểm tra `WrongProposer` khi `mode.is_pos()`; ở PoW mode bước đó bị bỏ qua, cổng duy nhất còn lại là `validate_proposal_block`.

### A2. Block reward 5/block ghi cho ai — và có yêu cầu proposer là validator không?

- `crates/sicash-core/src/payout.rs:45-54` — "`POW_BLOCK_REWARD: u64 = 5` … credited to the miner's bonded stake (`State::credit_block_reward`), taken from the daily pool, PoW phase only — it stops at the PoS transition". **Reward cộng vào bonded stake, KHÔNG bao giờ vào spendable balance** (`payout.rs:5-9`: "A block reward is credited to the miner's **bonded** stake, never to the spendable balance").
- `crates/sicash-core/src/state.rs:2557-2578` (`apply_block`): "credit the PoW block reward to the proposer's BONDED stake — 5 in PoW mode, 0 in PoS mode… The header's `proposer_pubkey` creates the validator record on first credit."
- `state.rs:1903-1946` (`credit_block_reward`): tạo record nếu chưa có — `.entry(*miner).or_insert_with(|| ValidatorRecord::new(*miner, *pubkey, epoch))` — rồi cộng reward vào `rec.bonded_stake`; trả về `became_validator` khi vượt `MINIMUM_BOND`. **Không có kiểm tra "proposer phải là validator" ở đây.**
- `crates/sicash-node/src/node.rs:232-237` (`block_reward_at_height`): PoW → 5, PoS → 0, theo `mode_at_height` (`node.rs:216-227`).

### A3. Mining state machine có chạy cho node chưa bond không?

- Có. `crates/sicash-node/src/main.rs:689-692` — "mining is ON by default in PoW mode; `--no-mine` disables it"; `main.rs:825-827` truyền `!no_mine` làm `mining_enabled`.
- `crates/sicash-node/src/node.rs:2045-2052` (`maybe_prepare_mining_job`): cổng duy nhất là `if !self.mining_enabled || self.miner_job_tx.is_none() { return false; }` và `if mode_at_height(...) != ChainMode::Pow { return false; }` — **không kiểm tra bond, không kiểm tra designated proposer**. Header template ghi `proposer: self.my_address` (node.rs, trong cùng hàm).
- `node.rs:1515-1560` (`act`, nhánh PoW): "propose only from a mined solution, at the engine's current round. The engine … skips the designated-proposer check in PoW mode — ANY proposer with a valid PoW solution may propose at any round".
- Lệnh `mine` riêng thì chỉ là DEMO, không phải đường đào thật: `main.rs:67-74` — "`mine` is a DEMO by design (Phase 13) … mines + verifies ONE solution … the production mining path is `run` with mining enabled (ADR-081)".

### A4. Proposal của node 0-stake bị accept hay reject — điều kiện gì?

- **Accept, nếu PoW hợp lệ.** `engine.rs:1138-1225` (`validate_proposal_block`): ở PoW mode kiểm tra (a) `header.target` phải bằng DAA target kỳ vọng, (b) light RandomX verifier chấp nhận `encode_without_nonce() || nonce`. Không có kiểm tra membership của proposer.
- Có regression test đúng cho trường hợp này: `engine.rs:4065` `pow_proposal_from_non_designated_miner_accepted` — "a proposal from ANY proposer with a valid PoW solution is accepted — here an outsider miner who is not the designated proposer for the round and not even in the validator set" (miner seed `0x55`, "never bonded, not in the validator set", `engine.rs:4052-4064`).
- Proposal được accept sẽ được rebroadcast: `node.rs:2384` — `self.net.broadcast(&msg, Some(&from))` trong nhánh `ProposalOutcome::Accepted` của `handle_inbound`. Peering cũng không yêu cầu validator: nhánh `Hello` (`node.rs:2309-2326`) chỉ ghi peer, không kiểm tra membership.
- **Nhưng accept ≠ finalize.** Finality cần >2/3 voting power ở precommit (`engine.rs:27-28`; `crates/sicash-consensus/src/lib.rs:162-164`: `quorum_threshold(total) = total*2/3+1`). Phiếu chỉ tính khi voter là validator: `engine.rs:1717-1718` (`on_vote_inner`) — voter ngoài set bị `VoteOutcome::Rejected(VoteRejectReason::UnknownVoter)` ("voter is not in the validator set", `engine.rs:265`). Node chưa bond tự bỏ phiếu cũng vô ích cho tới khi nó có bonded stake.
- Phía thuận lợi: validator hiện hữu **sẽ** prevote block của outsider nếu block được accept — `prevote_choice` (`engine.rs:1453-1490`) chỉ theo lock rule + timestamp (quá 120s tương lai thì nil), không xét proposer là ai. Tức là code không phân biệt block của ai, chỉ phân biệt block nào tới trước: "The first valid proposal for a round wins" (`engine.rs:18-22`), proposal thứ hai khác block bị `DuplicateProposal`.

### A5. Ngưỡng 1.000 — CẦN ĐÍNH CHÍNH: chỉ là tài liệu, code không enforce

- `payout.rs:43` — `MINIMUM_BOND: u128 = 1_000`; `payout.rs:168-170` — `is_active_validator(bonded_stake) = bonded_stake >= MINIMUM_BOND`.
- Nhưng `is_active_validator` **chỉ được dùng trong test** (payout.rs:459-469, state.rs:6241-6256), không có call-site nào trong consensus/node. Quy tắc admission thật sự được enforce là `ValidatorSet::from_state` (`validator_set.rs:80-90`): chỉ lọc `status() == Bonded`, mà `ValidatorRecord::status()` (`crates/sicash-core/src/stake.rs:88-90`) trả `Bonded` khi `bonded_stake > 0` — **bất kỳ số dương nào**.
- Hệ quả: sau **1 block finalize đầu tiên** của miner ngoài (bonded 0 → 5), record của nó tồn tại với bonded = 5 > 0 → nó đã nằm trong validator set với power 5 và phiếu của nó bắt đầu được tính. Mốc 1.000 chỉ là ngưỡng tài liệu ("becomes an active validator", `payout.rs:9-13`); 200 block thắng liên tiếp mới đạt 1.000 bonded.
- Lưu ý: ở thời điểm transition sang PoS, set bị cắt top-100 theo stake (`crates/sicash-consensus/src/transition.rs:268-280` `select_initial_validators`) — miner nhỏ vẫn vào nếu còn slot, nhưng xếp hạng theo stake.

### A6. Burn có chặn miner 0-balance không? Không.

- Burn 500/solution (`payout.rs:70-72` `BURN_PER_SOLUTION = 500`) chỉ áp cho **verified VCR claim** (task solutions), không áp cho block đã mine: `state.rs:1033-1064` — charge xảy ra trong `apply_vcr_op` khi claim được verify, capped bằng spendable balance, "A zero balance charges zero (no error: the claim still verifies)". Miner thuần đào block không submit claim thì không bị charge. Thêm nữa burn đang suspended ở epoch 0–3 (`payout.rs:75-78`, `BURN_SUSPENSION_EPOCHS = 4`); Part J hiện ở epoch 0 (height < 1.440).

### Kết luận (a)

**Đào-trước-bond-sau LÀ khả thi về mặt code — không có rào cản nào cấm node 0-stake đào, propose, và nhận 5/block vào bonded stake.** Đường này được thiết kế sẵn (ADR-064 auto-bond reward + PoW open proposer, có test hồi quy cho outsider miner). Nhưng có 4 rào cản thực tế, theo thứ tự nặng nhẹ:

1. **Cuộc đua PoW + first-seen:** mỗi round chỉ block hợp lệ đầu tiên được giữ; các node incumbent cũng đào mặc định và cũng propose. Miner ngoài phải thắng RandomX trước các node hiện hữu **và** proposal của nó phải tới được đa số validator trước proposal của họ. Đây là rào cản lớn nhất — phụ thuộc hashpower, không phải code.
2. **Finality phụ thuộc phiếu của người khác:** block của miner ngoài chỉ finalize khi >2/3 bonded stake (hiện ~3.000, quorum ~2.001) prevote/precommit nó. Code thì validator sẽ vote cho bất kỳ block hợp lệ nào tới trước, nhưng nếu block của incumbent tới trước ở cùng round thì block ngoài bị loại (`DuplicateProposal`).
3. **Chậm:** 5/block, cần 200 block thắng để đạt bonded 1.000; và reward là bonded (không spendable) nên đào không bao giờ cho ra số dư tiêu được — chỉ cho ra tư cách validator. Muốn giao dịch (transfer, bond thêm) vẫn cần spendable balance từ nguồn khác.
4. **Không có gì đảm bảo liveness cho miner lẻ:** node sau NAT không có inbound vẫn chạy được dạng leaf (dial-out, sync, vote nếu bonded — `docs/testnet/JOIN.md:206`), nhưng nó đóng góp ít gossip path hơn.

---

## (b) Giới hạn faucet enforce ở đâu?

### B1. Chỉ ở CLI local state file — KHÔNG on-chain, KHÔNG trong node

- `crates/sicash-node/src/faucet.rs:1-35` (doc đầu file): "The faucet is deliberately NOT a network service and NOT a protocol feature… Rate limiting lives in a local state file (`faucet-state.txt` in the faucet operator's data directory), not on-chain: the chain cannot tell one drip from any other transfer".
- Hằng số: `faucet.rs:38-46` — `FAUCET_DEFAULT_AMOUNT = 1_000`, `FAUCET_MAX_DRIP = 1_000`, `FAUCET_COOLDOWN_SECS = 86_400` (24h), `FAUCET_DAILY_CAP = 100_000`, `FAUCET_STATE_NAME = "faucet-state.txt"`.
- `faucet.rs:113-147` (`FaucetState::decide`, pure, không I/O): từ chối amount = 0, amount > 1.000, cùng địa chỉ trong 86.400s (`drip.at + COOLDOWN`), và tổng drip trong ngày UTC (`day_start`, `faucet.rs:101`) + amount > 100.000.
- `faucet.rs:249-251` (`path_in`): `datadir.join("faucet-state.txt")`. Trên host live: `/home/ubuntu/sicash-partj-bootstrap/faucet-state.txt` (xem (e)).
- Format file (`faucet.rs:159-176` `render`, `faucet.rs:232-258` `load`/`save`): text, một dòng `drip <address-hex> <unix-secs> <amount>` mỗi drip + 2 dòng comment đầu; `load` thiếu file → state rỗng ("a missing file means 'no drips yet'"); `save` ghi file tmp rồi rename (atomic rename, **không có file lock**); `render` chỉ giữ 2 ngày gần nhất (`KEEP_SECS = 2 * COOLDOWN`, `faucet.rs:49`).
- Thứ tự enforce trong CLI (`crates/sicash-node/src/main.rs:1010-1050` `cmd_faucet`): `load` → `decide` (từ chối trước khi ký) → `sign_and_submit` → **chỉ khi mempool accept mới** `record` + `save` ("Only a mempool-accepted drip consumes the cooldown", `main.rs:1040-1044`). Submit lỗi không đốt cooldown của recipient.
- `docs/testnet/FAUCET.md` (§ "Operator notes"): "One faucet operator, one state file. The rate limits are enforced per state file. Two faucet operators with two state files would each enforce their own limits … (A global on-chain limit would make the faucet a protocol rule; that is explicitly not done — ADR-046.)"

### B2. Ai bypass được bằng cách nào

- **Xóa/sửa `faucet-state.txt`:** `load` thiếu file = rỗng → toàn bộ cooldown + daily cap reset ngay. File hiện tại trên host là mode `0664` (`-rw-rw-r--`, xem (e)), không phải 0600 như key — bất kỳ ai có quyền ghi datadir đều sửa được. Đây là bypass tầm thường nhất, nhưng chỉ người giữ máy host (operator) mới làm được.
- **Nhiều địa chỉ:** cooldown tính theo từng recipient address (`decide` so `drip.address == address`), nên N địa chỉ = N drip/ngày, mỗi cái 1.000. Đây là hành vi hợp lệ theo code, không phải lỗi — cap duy nhất chặn là daily cap 100.000 (tối đa 100 drip/ngày cho mọi địa chỉ cộng lại).
- **Restart service / restart node:** không reset gì — state nằm trong file, persist qua restart. Restart chỉ mất mempool (in-memory), không mất `faucet-state.txt`.
- **Chạy 2 faucet CLI / 2 state file trên cùng faucet account:** mỗi tiến trình enforce limit của file riêng; 2 operator = 2× cap. Đã được cảnh báo trong FAUCET.md (trên).
- **Race khi chạy song song:** `save` không lock file — 2 tiến trình `faucet` cùng lúc có thể cùng `decide` OK rồi ghi đè lẫn nhau, làm mất 1 dòng drip (double-drip vượt cap). Chưa có bằng chứng lỗi này từng xảy ra; chỉ là thiếu sót cần sửa nếu làm service (xem (f)).
- **Bypass hoàn toàn không cần state file:** bất kỳ ai cầm `faucet_key` đều có thể dùng `transfer` thường (không qua `faucet` CLI) để rút sạch balance — giới hạn chỉ tồn tại trong lệnh `faucet`, không tồn tại ở tầng tài khoản. Faucet account là "ordinary account … no special powers" (`faucet.rs:8-14`).

### Kết luận (b)

Giới hạn 1 drip/địa chỉ/24h + cap 100.000/ngày **chỉ là quy ước của CLI trên máy operator**, lưu trong `faucet-state.txt` (text, `drip <addr> <unix> <amount>`, giữ 2 ngày, persist qua restart). On-chain không biết drip là gì. Bypass khả thi: xóa file, dùng nhiều địa chỉ (tới cap ngày), chạy nhiều state file, hoặc dùng thẳng key để transfer. Mức độ bảo vệ thực tế = mức độ operator giữ máy host + giữ key.

---

## (c) Faucet CLI ký tx thế nào?

### C1. Key đọc từ đâu

- `main.rs:1010-1050` (`cmd_faucet`): `--datadir` (bắt buộc), `--key-file` mặc định `"faucet_key"` (`main.rs:1023`), `--rpc`/`--rpc-socket` tới node.
- `main.rs:896-909` (`load_signing_key`): `datadir.join(key_file)`; thiếu file → lỗi "key file not found". Đọc bằng `keys::read_secret_key` (`crates/sicash-node/src/keys.rs:114-128`): file text hex 32 bytes.
- Key được tạo bởi `init --faucet`: `main.rs:608-615` — "The faucet key is never the node key or the agent key", ghi bằng `keys::write_secret_key` (`keys.rs:87-98`): file hex + `fs::set_permissions(0o600)`, từ chối ghi đè file đã có. Trên host live: `/home/ubuntu/sicash-partj-bootstrap/faucet_key`, mode `0600` (xác nhận ở (e)).
- Faucet address = địa chỉ suy ra từ pubkey của key đó; nó phải là địa chỉ được fund trong genesis (`main.rs:674-677`: "fund the faucet address in the testnet genesis before it can drip").

### C2. Build tx gì, ký thế nào, submit qua RPC nào

- Build: `TxBody::Transfer { recipient: to_addr, amount: Amount(amount) }` (`main.rs:1032-1040`), amount mặc định 1.000, tối đa 1.000 (bị `decide` chặn trước).
- Ký: `main.rs:913-961` (`sign_and_submit` → `sign_and_submit_with_pubkey`): `load_signing_key` → `sender = Address::from_pubkey(public_key)` → `chain_id = rpc_chain_id(rpc)` (gọi RPC `node_status`) → `nonce = rpc_next_nonce(rpc, &sender)` (gọi RPC `get_account`) → `Transaction { sender, nonce, memo: [], body }` → `SignedTransaction::sign(chain_id, tx, &signing)` (ed25519, chain-bound). **Ký hoàn toàn local trong tiến trình CLI.**
- Submit: cùng hàm, `rpc_call_target(rpc, "submit_tx", {"tx": <hex>})` (`main.rs:949-957`). RPC handler `crates/sicash-node/src/rpc.rs:667-695`: decode tx → `pool.submit(stx, chain_id, &state)` (mempool kiểm tra signature/nonce/sender — `crates/sicash-mempool/src/lib.rs:230-270`) → trả `{"tx_hash": ..., "status": "accepted"}`.
- Output của CLI (`main.rs:1046-1049`): in `tx_hash` + `status`, rồi `"faucet: dripped {amount} TEST tokens to {addr}"`. **"accepted" ở đây = mempool đã nhận, KHÔNG phải đã finalize, KHÔNG phải đã vào block.**

### C3. Drip pending ~2 phút trong mempool là do đâu

- `submit_tx` chỉ đưa tx vào mempool của **đúng node được `--rpc` trỏ tới**; không có mempool gossip (ADR-036): `main.rs:1056-1060` (doc của `cmd_bond`, cùng cơ chế): "a bond sent to a node that never proposes is never included — there is no mempool gossip (ADR-036)". Tx chỉ được include khi một node **propose block** và nhặt tx đó từ mempool của chính nó (`node.rs:2103` `candidates` trong `maybe_prepare_mining_job`).
- Block target 60s (`payout.rs:86-88` `BLOCK_TARGET_SECONDS = 60`), và block chỉ finalize khi đạt quorum >2/3 — nên từ "accepted" tới "tiền vào balance" mất ít nhất 1 block, thường 2–3 block nếu proposer của round đó không phải là node nhận tx, hoặc round bị split/wedge rồi re-propose. 2 phút ≈ 2 block là đúng với cơ chế này, không phải lỗi.
- Rủi ro kèm theo: mempool là in-memory (không có persist khi restart — xem `docs/partj-10x/audit.md:89-92` B9, đề xuất "persist the mempool to disk" như việc chưa làm). Nếu node nhận drip restart trước khi tx được include, tx mất và drip **không** được ghi vào `faucet-state.txt` (vì `record` chỉ chạy sau accept — nhưng accept đã xảy ra rồi, nên state file đã ghi drip dù tx mất; recipient sẽ bị tính là đã nhận dù chưa có tiền — edge case của thứ tự record-after-accept khi node crash sau đó).

### C4. Key có bao giờ rời khỏi host không?

- **Không, theo code.** Không có đường code nào gửi key, seed, hay file key đi đâu: `sign_and_submit` chỉ gửi **tx đã ký** (bytes hex) qua RPC `submit_tx`; RPC doc ghi rõ "The RPC **never signs anything and never sees a private key**. `submit_tx` accepts pre-signed transactions only" (`rpc.rs:33-40`). Key chỉ được đọc từ file local (`load_signing_key`) và dùng trong RAM của tiến trình CLI trên cùng máy.
- Điều kiện để điều này đúng trong thực tế: lệnh `faucet` phải chạy **trên host** (như launch record Part J ghi: "executed on the host with the bootstrap faucet key via host-local RPC 9443", `docs/testnet/genesis-launch-2026-12-07-partj.txt:100-102`). Nếu ai đó copy `faucet_key` ra ngoài thì key đã rời host — code không ngăn được việc copy file; nó chỉ không tự gửi key đi.

---

## (d) Có sẵn surface nào cho drip tự phục vụ không?

**Không — đã kiểm tra, không có.**

- RPC methods đầy đủ, liệt kê trong `crates/sicash-node/src/rpc.rs:418-800` (`handle_method`): `node_status`, `get_account`, `get_points`, `get_task`, `list_tasks`, `get_claim`, `list_claims`, `get_difficulty`, `submit_tx`, `get_validator`, `health`, `agent_status`. **Không có `faucet` / `drip` / `request_drip` hay method nào tương tự**; method lạ trả lỗi `unknown method '{other}'` (`rpc.rs:800`). `submit_tx` chỉ nhận tx **đã ký sẵn** — nó không ký thay ai và không cấp coin.
- Không có flag chạy faucet HTTP server: grep toàn repo không thấy `faucet-server`, `--faucet-server`, hay HTTP framework nào trong `Cargo.toml` (không axum/warp/hyper/actix/tiny_http). Lệnh `faucet` là CLI một-shot duy nhất (`main.rs:283` dispatch, `main.rs:1010`).
- RPC tự nó cũng không public được: `rpc.rs:3-16` — "A minimal JSON-over-HTTP server on localhost only … The server binds **loopback only** (`127.0.0.1` or `::1`). A non-loopback `rpc_addr` is refused at startup"; `is_loopback_addr` (`rpc.rs:174-186`) chỉ chấp nhận `127.0.0.1`/`::1`; **không có auth** ("There is **no authentication** in Phase 6… Do not forward this port, do not put it behind a proxy", `rpc.rs:17-26`). Mở RPC ra internet để "tự phục vụ" sẽ cho bất kỳ ai submit tx tùy ý — không phải phương án.
- Grep `faucet` toàn repo (code + docs) chỉ trúng: `crates/sicash-node/src/faucet.rs`, `cmd_faucet`/`init --faucet` trong `main.rs`, `docs/testnet/FAUCET.md`, các launch record, và 1 test `supply_reconcile.rs`. Không có service, endpoint, hay cron nào khác.

---

## (e) Triển khai faucet service trên host Oracle có khả thi không? (SSH chỉ-đọc)

Host: `147.5.119.52`, user `ubuntu`, SSH qua proxy CONNECT với `-i ~/.ssh/id_ed25519`. Chỉ chạy lệnh đọc. Thời điểm đo: 2026-12-08 ~00:20 +07 (17:21 UTC trên host).

### E1. Tài nguyên thực tế

| Hạng mục | Kết quả đo | Nhận xét |
|---|---|---|
| RAM | tổng 952 MB; used 728 MB; **free 31 MB; available 223 MB**; swap 2.047 MB, đã dùng 309 MB | **Rất chật.** Máy 1 GB, đã dùng ~3/4, swap đang ăn 309 MB. |
| CPU | `nproc` = **2**; load average **0.70 / 0.95 / 0.98**; uptime 9 ngày | 2 vCPU, load ~1.0 — đang bận vừa phải (node + miner RandomX). |
| Disk | `/` 48 GB, used 6.2 GB, **avail 42 GB (13%)** | Rộng rãi. Datadir bootstrap chỉ 584 KB. |
| Tiến trình | **1** `sicash-node` đang chạy (pid 117685) | Bootstrap Part J. |
| Runtime | `python3` **3.12.3** có sẵn (`/usr/bin/python3`); **`node` không có** (`node: command not found`) | Service chỉ nên dùng Python stdlib (hoặc Rust binary có sẵn); không có Node.js, không cài thêm gì khi chưa có quyết định. |

### E2. Cổng đang mở (`ss -tlnp`)

| Cổng | Bind | Process | Ghi chú |
|---|---|---|---|
| **9333** | `0.0.0.0:9333` | `sicash-node` pid 117685 | P2P public — bootstrap mà joiner dial tới. |
| **9443** | `127.0.0.1:9443` | `sicash-node` pid 117685 | RPC loopback-only, đúng thiết kế (xem (d)). |
| 22 | `0.0.0.0:22` + `[::]:22` | sshd | SSH. |
| 111 | `0.0.0.0:111` + `[::]:111` | rpcbind | Mặc định hệ thống, không liên quan SICASH. |
| 53 | `127.0.0.53` / `127.0.0.54` | systemd-resolved | DNS loopback. |

**Không có cổng public nào khác.** Muốn faucet service nghe public (ví dụ 9444) thì phải mở thêm ingress ở OCI security list — **không kiểm chứng được từ SSH**: `ufw` không được cài (`ufw: command not found`), `iptables -L` bị từ chối vì không có root ("Permission denied (you must be root)"). Tức là firewall host-level không đọc được; còn OCI security list thì chỉ xem được trên console Oracle, không phải từ SSH. Kết luận ở đây: cổng public mới **chưa mở**, và việc mở là thao tác ngoài code, cần operator làm trên console.

### E3. Datadir + faucet state live trên host (chỉ đọc)

- `/home/ubuntu/sicash-partj-bootstrap/` chứa: `agent.toml`, `agent_key`, `chain.log`, `config.toml`, `faucet_key`, `faucet_key.pub`, `faucet-state.txt`, `genesis.txt`, `node_key`.
- `config.toml` (đọc trực tiếp): `chain_id = 6001401926297059338`, `listen_addr = "0.0.0.0:9333"`, `rpc_addr = "127.0.0.1:9443"`, `advertise_addr = "147.5.119.52:9333"`, `key_file = "node_key"`, `bootstrap = ""`.
- `faucet_key`: mode **0600** (`-rw-------`, 65 bytes) — đúng. `faucet-state.txt`: mode **0664** (`-rw-rw-r--`, 388 bytes) — lỏng hơn key.
- Nội dung `faucet-state.txt` lúc đo (3 dòng drip, đều ngày 2026-12-07):
  - `drip b7a4f516…8d2689 1796627466 1000`
  - `drip 48c58b91…b5f575 1796627472 1000`
  - `drip 835f3cb8…a411 1796663093 1000`
  
  → đã drip 3.000 → faucet balance còn **997.000**, khớp với bối cảnh nhiệm vụ. (Launch record Part J ghi 998.000 sau 2 drip ở height 178; drip thứ 3 là drip thêm sau đó.)
- Các datadir chain cũ vẫn nằm trên host (`sicash-node-partg/h/i/j`, `sicash-partc/d/e/f/g-archive`…) — không đụng tới.

### Kết luận (e)

**Khả thi về mặt kỹ thuật, nhưng headroom RAM rất mỏng.** Một service Python stdlib (chỉ dùng `http.server`, ~20–50 MB RAM) chạy được trên 223 MB available; một service Rust biên dịch sẵn cũng được; Node.js thì không có sẵn. Disk thừa. Cổng public mới chưa mở và cần operator mở trên OCI console (không làm được từ SSH, không tự động được từ code). Rủi ro lớn nhất trên host không phải CPU/disk mà là **RAM 1 GB đã cạn + swap đang dùng** — thêm service nặng hoặc để service leak memory là có thể đẩy node bootstrap vào swap/OOM. Service phải nhẹ, giới hạn chặt, và chạy dưới user riêng hoặc cùng user `ubuntu` nhưng không được đụng tiến trình node đang chạy.

---

## (f) Các file cần đổi nếu làm faucet service

Nguyên tắc: **service mới riêng biệt, không đụng consensus/state/engine.** Mọi giới hạn hiện tại phải được giữ nguyên trong service, cộng thêm các giới hạn mà endpoint public bắt buộc phải có.

### F1. File mới (tạo thêm, không sửa code cũ)

| File mới (đề xuất) | Nội dung |
|---|---|
| `scripts/faucet-server.py` (hoặc `crates/sicash-faucet-server/src/main.rs` nếu muốn Rust) | HTTP server tối thiểu: nhận `POST /drip {"address": "<hex>"}`, validate địa chỉ, gọi đường drip hiện có, trả `tx_hash` + trạng thái. Ưu tiên Python stdlib vì host đã có python3.12.3, RAM 1 GB, không có node; Rust là phương án 2 (dùng chung crate `faucet.rs`, nặng hơn lúc build nhưng nhẹ lúc chạy). |
| `scripts/faucet-server.service` (systemd unit, deploy trên host) | Chạy service dưới user `ubuntu`, `Restart=on-failure`, giới hạn memory (`MemoryMax`), chỉ bind cổng đã chọn. Đây là file deploy, không phải code consensus. |
| `docs/testnet/FAUCET-SERVICE.md` (mới) | Ghi rõ endpoint, giới hạn, cách mở cổng OCI, cách giám sát; link từ `FAUCET.md` + `JOIN.md`. |

### F2. File sửa (chỉ sửa ở lớp CLI/service, không sửa consensus)

| File | Sửa gì, vì sao |
|---|---|
| `crates/sicash-node/src/faucet.rs` | **Giữ nguyên** toàn bộ hằng số + `decide`/`record`/`load`/`save` (giới hạn 1.000/drip, 24h/địa chỉ, 100.000/ngày, file `faucet-state.txt`). **Bắt buộc thêm:** file lock (vd `flock`) quanh `load → decide → record → save`, vì service chạy liên tục + operator có thể chạy tay lệnh `faucet` cùng lúc — hiện `save` không lock (xem (b) B2). Nếu service gọi CLI qua subprocess thì lock vẫn cần ở phía CLI. |
| `crates/sicash-node/src/main.rs` (`cmd_faucet`) | **Không đổi logic drip.** Chỉ thêm (nếu cần): flag `--json` để service parse output máy-đọc được (`tx_hash`, `status`), thay vì parse text người-đọc. Không thêm quyền mới, không đổi key handling. |
| `docs/testnet/FAUCET.md` | Thêm mục service: endpoint, giới hạn giữ nguyên, cảnh báo "một state file duy nhất" (service là writer duy nhất; operator không chạy tay `faucet` song song khi service đang chạy, hoặc phải qua cùng lock). |
| `docs/testnet/JOIN.md` (§6) | Đổi "Get test tokens from the faucet (FAUCET.md)" thành link tới endpoint service (địa chỉ + cách gọi bằng `curl`), để joiner thật sự tự phục vụ không cần liên hệ operator. |
| `docs/testnet/MONITORING.md` | Thêm check: service còn sống, balance faucet, số drip hôm nay (đọc `faucet-state.txt`). |

### F3. Tuyệt đối KHÔNG đụng

- `crates/sicash-core/src/*` (state, payout, stake), `crates/sicash-consensus/src/*` (engine, validator_set, transition), `crates/sicash-mempool/src/*`, genesis, chain id. Faucet service chỉ là client ký Transfer như mọi operator khác.
- Không thêm RPC method `drip` vào `rpc.rs`: RPC không có auth và bind loopback theo thiết kế; nhét drip vào RPC rồi mở RPC ra ngoài sẽ phá trust model (xem (d)).

### F4. Cơ chế giới hạn phải giữ nguyên trong service + phải thêm mới

Giữ nguyên (từ `faucet.rs` + `cmd_faucet`):
- 1.000/drip tối đa, 1 drip/địa chỉ/24h, 100.000/ngày UTC, state file duy nhất `faucet-state.txt` trong datadir bootstrap, record-chỉ-sau-mempool-accept, key `faucet_key` mode 0600 ở trên host, submit qua loopback RPC `127.0.0.1:9443`, drip là Transfer thường (không mint, không đặc quyền).

Phải thêm mới (vì endpoint public, code hiện tại không có):
- **Per-IP rate limit** (vd 1 request/IP/giờ hoặc vài request/ngày) — nếu không, kẻ tấn công dùng 100 địa chỉ mới sẽ rút cạn daily cap 100.000 trong một ngày và chặn hết joiner thật.
- **Validate địa chỉ chặt** (32-byte hex, từ chối địa chỉ faucet tự drip cho chính nó, từ chối amount do client tự chọn — server tự fix amount = 1.000).
- **Chống abuse/DoS:** giới hạn kích thước body, timeout, không log key, không trả chi tiết lỗi nội bộ; cân nhắc proof-of-work nhỏ hoặc captcha nếu bị spam (chưa cần ngay, nhưng phải có chỗ cắm vào).
- **Single-writer:** service là tiến trình duy nhất được ghi `faucet-state.txt` (khóa file như F2); mọi drip tay của operator đi qua service hoặc dừng service trước.
- **Giám sát cạn quỹ:** faucet còn 997.000 ≈ 9,97 ngày ở full cap 100.000/ngày; service nên trả lỗi rõ khi balance < 1.000 và log để operator plan genesis tiếp theo (không tự "top up" bằng mint — không có mint).

---

## Verdict

**Đường khả thi nhất cho self-serve là faucet service, không phải đào-trước-bond-sau.** Đào-trước-bond-sau được code cho phép thật (PoW mode bỏ kiểm tra designated proposer, reward 5/block auto-bond vào stake, đã có test hồi quy cho outsider miner, và ngưỡng 1.000 thực ra không bị enforce — chỉ cần bonded > 0 là đã vào validator set), nhưng nó bắt miner ngoài thắng cuộc đua RandomX và cuộc đua first-seen từng round trước các node incumbent cũng đang đào, rồi chờ >2/3 stake của người khác vote cho block của mình, với tốc độ tối đa 5/block và reward chỉ là bonded không tiêu được — thực tế là chậm, không chắc chắn, và không cho ra đồng spendable nào. Ngược lại, faucet service chỉ là một HTTP server nhỏ đặt trước lệnh `faucet` CLI đã có sẵn (giới hạn 1.000/drip, 24h/địa chỉ, 100.000/ngày đã enforce trong `faucet-state.txt`), key không bao giờ rời host, không đụng một dòng consensus nào, và host Oracle đủ sức chạy nó bằng Python stdlib trên 223 MB RAM còn trống — **rào cản lớn nhất không phải code mà là vận hành: RAM host chỉ còn 223 MB available trên tổng 1 GB, cổng public mới chưa mở (phải mở trên OCI console, không kiểm chứng hay làm được từ SSH), và endpoint public bắt buộc phải thêm per-IP limit + file lock cho state file, nếu không daily cap 100.000 sẽ bị rút cạn bởi 100 địa chỉ mới trong một ngày và toàn bộ joiner thật bị chặn.**
