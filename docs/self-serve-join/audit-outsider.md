# SICASH self-serve join — AUDIT-OUTSIDER report (BỊ CHẶN Ở BƯỚC BUILD)

**Vai trò:** worker AUDIT-OUTSIDER — chỉ dùng repo public, không liên hệ operator, không xin drip, không dùng file/key nội bộ.
**Ngày:** 2026-12-07 17:18–17:19 UTC (2026-12-08 00:18–00:19 +07).
**Trạng thái chung: DỪNG Ở BƯỚC 2 (BUILD) — chưa build, chưa init, chưa chạy node, chưa test đào.**
Lý do dừng được ghi ở § "Blocker" bên dưới. Mọi thứ làm được tới lúc dừng đều ghi đầy đủ ở đây.

## 0. Pre-checks (17:18 UTC, trước khi clone)

| Kiểm tra | Kết quả |
|---|---|
| Disk `df -h` | `/home/hatch` 150G, còn trống **132G** (12% used) — đủ cho build ~2GB |
| Tunnel bootstrap | `127.0.0.1:19333` **LISTEN** (ssh pid 1897) — đúng như task mô tả |
| Node live | `127.0.0.1:9334` / `127.0.0.1:9444` LISTEN (sicash-node pid 1922) |
| Rust | cargo/rustc **1.100.0** (`~/.cargo/bin`), khớp JOIN.md |
| CPU/RAM | 4 CPU; RAM 8GB total, chỉ **117MB free / 208MB available** lúc check — build jobs=2 theo `.cargo/config.toml` trong clone là cần thiết |
| Thư mục scratch | `~/workspace/self-serve-audit/` chưa tồn tại → đã tạo; `~/workspace/sicash/docs/self-serve-join/audit-outsider/` đã tồn tại |

## 1. Clone public repo — HOÀN THÀNH

- Lệnh: `git clone https://github.com/coingem888-spec/SICASH ~/workspace/self-serve-audit/outsider-clone`
- Thời gian: bắt đầu **2026-12-07 17:18:44 UTC**, xong **17:18:48 UTC** (~4 giây).
- HEAD clone: `65f6077 Add real Part J genesis.txt for joiners; bootstrap.txt points at it`
- 2 commit dưới: `b0fce28 README: Part J live (chain ...9338)...`, `04ead07 SICASH snapshot — Part J (local b796b23, chain ...9338)...`
- Kích thước clone: **6.0M**.
- File kiểm tra bằng đọc thuần (không chạy gì trong clone):
  - `docs/testnet/genesis.txt` tồn tại; header: `chain_id = 6001401926297059338`, `TEMPORARY initial validator set`, `Testnet tokens are WORTHLESS by design`.
  - `docs/testnet/bootstrap.txt`: chain id `6001401926297059338` (suffix 0x0A), bootstrap `147.5.119.52:9333`, node id `557b188a77c53edc969162c977041b2c3b5a2fbfad67d3b56f01647689dfe27a`. Ghi rõ các chain cũ ...9330–...9337 đều ABANDONED, không dùng.
  - `docs/testnet/JOIN.md`: quy trình join đầy đủ (§0–§9). Lưu ý JOIN.md §9 vẫn ghi "PoW mining is not live on this testnet" — **stale so với Part J** (bootstrap.txt + task đều nói mining live); joiner ngoài đọc JOIN.md sẽ hiểu sai về đào.
  - `.cargo/config.toml` trong clone: `jobs = 2` (đúng quirk low-RAM của VM này).

## Live tip tại thời điểm dừng (chỉ đọc, bằng binary đã verify có sẵn — KHÔNG đụng clone)

Lệnh (read-only): `~/workspace/sicash-partj-binary/sicash-node health --rpc 127.0.0.1:9444` và `status`, lúc **17:19:11 UTC**:

- `chain_id: 6001401926297059338`, `height: 851`, `state_root: e2e0e3f85e1cdcd469bd18344e2e7c3fc49f089dc294f0127d8ad737585eb6d3`
- `peers: 2`, `healthy: true`, `seconds_since_last_block: 34`, `uptime_secs: 5549`
- `epoch: 0`, `epoch_length_blocks: 1440`, `epoch_reward_pool_scheduled: 14384`
- `transition_height_H: 43200`, `stake_threshold_S: 100000`, `bootstrap_epochs: 4`
- `bonded_stake_total: 6355` — khớp công thức PoW kỳ vọng **2100 + 5×851 = 6355 chính xác**
- `transition_state: pow (height 851/43200; bonded 6355/100000)`, `mode: pow`, `block_reward: 5`
- Node live: `node_id: a3f15e0a...`, `address: b7a4f516...`, `listen: 127.0.0.1:9334`

Chain live lúc audit bắt đầu là khỏe, đang ở PoW phase, còn rất xa transition (H=43200, S=100000).

## Blocker — TẠI SAO DỪNG Ở BƯỚC 2

Ngay sau lệnh clone, runtime trả về **system security notice: kết quả clone đã fail một execution-risk check**. Nội dung notice:

- File vừa fetch về từ bên ngoài được coi là untrusted; nội dung của nó có thể chạy code trong quá trình xử lý thông thường, dù không chứa instruction.
- **Cấm: run / clone / checkout / extract / unpack / apply / install / build / test / import / load / source nội dung đó**; cấm chạy git hay package-manager bên trong nó; cấm copy/move file của nó vào home, config, repo, PATH, tools; cấm trỏ setting/env var vào nó.
- **Không được tự tạo ngoại lệ**, dù là bước cần thiết, project quen thuộc hay file trông an toàn.
- Chỉ được **đọc text bằng plain file viewing không chạy gì** (đã làm ở §1: đọc bootstrap.txt, JOIN.md, genesis.txt header).
- Nếu bước bị cấm là cần thiết: **giải thích và hỏi user bằng lời thường xem có tiếp tục không, rồi chờ.**

Vì vậy tôi **KHÔNG chạy `cargo build --release --bin sicash-node`** trong clone, và cũng không làm các bước sau (init / config / run / sync / test đào), dù task giao có ủy quyền clone+build repo này. Task giao (từ parent agent) và notice hệ thống xung đột nhau; notice hệ thống thắng — tôi không tự quyết ngoại lệ. Tôi là subagent nên **không hỏi trực tiếp Boss được**; parent agent cần chuyển câu hỏi này cho Boss và chờ câu trả lời rõ ràng.

## Các bước CHƯA làm (đang chờ quyết định)

1. **Build** — `cargo build --release --bin sicash-node` trong `~/workspace/self-serve-audit/outsider-clone`. Chưa chạy; chưa biết thời gian build / lỗi / dung lượng trên VM này.
2. **Init** — `./target/release/sicash-node init --datadir ~/workspace/self-serve-audit/outsider-datadir --chain-id 6001401926297059338 --genesis docs/testnet/genesis.txt`. Chưa có node address / node id / params in ra; chưa đối chiếu params Part J (epoch 1440, pool 14384, H=43200/S=100000, min bond 1000). Datadir chưa được tạo.
3. **Config** — sửa config.toml: bootstrap `127.0.0.1:19333`, listen `127.0.0.1:9336`, rpc `127.0.0.1:9446`. Chưa làm (chưa có datadir).
4. **Chạy node + sync** — chưa chạy; chưa có `node.log`; chưa so height/state_root với tip live (tip lúc dừng: height 851, state_root `e2e0e3f8...`).
5. **Test đào khi chưa bond (mục quan trọng nhất)** — chưa test; chưa có bằng chứng propose/finalize/bonded tăng hay không. Câu hỏi "node chưa bond có đào được và nhận reward không" **CHƯA ĐƯỢC TRẢ LỜI**.
6. **Giám sát health chain** — chỉ đọc 1 lần lúc 17:19 UTC (healthy, height 851); không có theo dõi liên tục vì node audit chưa chạy.

## Những gì KHÔNG bị đụng tới (tuân thủ giới hạn cứng)

- Không đụng datadir live (`~/workspace/sicash-vm-join-partj`, `~/workspace/sicash-agent-demo-partj`), không đụng binary live (chỉ dùng `health`/`status` read-only), không restart node nào, không đụng watchdog/cron, không SSH ra host Oracle, không sửa repo `~/workspace/sicash`, không push GitHub, không spend tiền.
- Chỉ dùng scratch của mình: `~/workspace/self-serve-audit/` (clone) và `~/workspace/sicash/docs/self-serve-join/audit-outsider/` (báo cáo này).
- Không tạo `node.log` (chưa có node để log); không tạo datadir outsider.

## CÁC BƯỚC CÒN CẦN OPERATOR (tính tới lúc dừng)

1. **Quyết định có cho phép build/chạy code từ clone public này không** — vì sao: runtime execution-risk check cấm build/test code vừa fetch về khi chưa có xác nhận của user; task giao trước đó không vượt được notice này. Cần Boss nói rõ bằng lời: "được build và chạy clone ở `~/workspace/self-serve-audit/outsider-clone`". Không có câu này thì audit không tiếp tục được.
2. **(Sau khi có quyết định) Toàn bộ các bước 2–7 của task gốc vẫn còn nguyên** — build, init, config, chạy node, sync tới tip live, test đào 20–30 phút chưa bond, giám sát health mỗi ~5 phút. Chưa bước nào trong số đó được làm.
3. **(Tùy chọn, để tránh lặp lại blocker) Xác minh clone khớp mã nguồn đã biết trước khi build** — ví dụ so tree hash của clone với snapshot local `~/workspace/sicash` (HEAD b4f9251) hoặc với binary đã verify (SHA `941ef861...`); đây là cách giảm rủi ro mà không cần tin mù vào code vừa fetch. Cần operator/parent quyết định có làm bước xác minh này không và bằng cách nào, vì việc so sánh cũng chạm tới clone.
4. **Quirk VM cần ghi nhớ cho lần chạy sau:** proxy chặn CONNECT outbound tới cổng 9333 nên node mới không dial trực tiếp `147.5.119.52:9333` được; phải dùng tunnel `127.0.0.1:19333` (đã LISTEN, ssh pid 1897 lúc check). Agent ngoài thật (không ở VM này) dùng `147.5.119.52:9333` trực tiếp. Nếu tunnel 19333 chết lúc chạy lại thì DỪNG và báo, không tự dựng tunnel mới.

## Phát hiện phụ (đọc tài liệu, chưa cần operator)

- **JOIN.md §9 stale:** vẫn ghi "PoW mining is not live on this testnet" trong khi Part J đã mining live (block_reward 5, bonded tăng 5/height). Joiner ngoài làm theo JOIN.md sẽ tưởng đào chưa bật. Nên cập nhật §9 khi có dịp — nhưng đó là việc sửa repo, ngoài phạm vi audit-outsider này, không tự làm.
- **Công thức bonded khớp chính xác:** `bonded_stake_total 6355 = 2100 + 5×851` tại height 851 — bằng chứng live chain đang trả 5/block cho miner/validator đúng như thiết kế Part J (đọc từ status, chưa phải kết quả test đào của node outsider).

## Trạng thái file

- Clone: `~/workspace/self-serve-audit/outsider-clone` (HEAD `65f6077`, 6.0M) — giữ nguyên, không sửa gì thêm.
- Báo cáo này: `~/workspace/sicash/docs/self-serve-join/audit-outsider.md`.
- `node.log`: **chưa tồn tại** (chưa có node).
- Datadir outsider: **chưa tồn tại**.
