# Fresh launch Part C — decision pack (PROPOSAL, Phase 12 binary)

**Status: PROPOSAL ONLY. Không có gì trong file này là quyết định.
Không launch, không deploy, không wipe, không chain mới tồn tại.
Mọi bước đều cần Boss duyệt rõ ràng trước khi làm.**

Viết ngày 2026-11-30, sau khi Phase 12 xong (commit `852c141`).
Bản kế hoạch gốc vẫn đúng: `docs/phase11/a/fresh-launch-plan.md`
(viết cho binary Phase 10). File này chỉ cập nhật những gì Phase 12
làm thay đổi, và tách rõ 2 việc hay bị nhầm thành một.

## 1. Cái gì đã đổi từ bản Phase 11a

- **Binary launch giờ là Phase 12, không còn Phase 10.**
  Commit `852c141`, `cargo test --workspace` 491 passed / 0 failed,
  `local-testnet.sh` PASS, `phase12-testnet.sh` PASS (finalize tới
  height 181, settlement + burn khớp EXACT). Đã verify độc lập,
  báo Boss ngày 30/11 lúc 15:56 VN.
- **Lý do phải launch mới thì KHÔNG đổi.** Phase 12 chỉ chạm
  networking ở 1 test (thêm `nonce`/`target` vào fixture, 2 dòng);
  không đổi framing, Hello, version (`PROTOCOL_VERSION = 1`).
  Nhưng BlockHeader đã đổi (thêm nonce + target, 156→196 byte) nên
  node Phase 12 vẫn không peer được với bootstrap live đang chạy
  binary pre-Phase-10, và không thể upgrade tại chỗ — đổi binary là
  fork khỏi chain cũ. Chain 28/11 (chain id `6001401926297059330`,
  bootstrap `147.5.119.52:9333`) vẫn là ngõ cụt.
- **Chain id mới đề xuất không đổi:** suffix `0x03` →
  `6001401926297059331`. (Bản Phase 11a đã đề xuất; chưa ai quyết.)
- **`scripts/make-public-genesis.sh` vẫn hard-code chain id cũ**
  (dòng 39: `6001401926297059330`) — lúc launch phải sửa cùng lúc
  với việc thêm constant chain-id mới, như bản Phase 11a đã ghi.

## 2. Phân biệt quan trọng: launch testnet BFT ≠ bật đào PoW

Launch Part C là **public testnet BFT với validator set tạm**
(giống mô hình launch 28/11) — chạy trên binary Phase 12 để
người ngoài join, bond, propose được.

Nó **KHÔNG** bật đào PoW, vì 2 thứ còn thiếu (Phase 12 đã ghi rõ,
không giấu):

1. **PoW block reward amount/source — chưa quyết (quyết định của Boss).**
   `credit_block_reward` nhận amount làm tham số; chưa có giá trị
   thì không có issuance, không có block PoW nào được sản xuất.
   Hai nguồn đã nêu trong OPEN_QUESTIONS: lấy từ daily pool hay
   phát hành riêng. Lưu ý thẳng: pool 14.384/ngày đã là toàn bộ
   issuance trong mô hình halving (tổng cung 20.996.990) — lấy từ
   pool thì pha loãng point reward, phát hành riêng thì phá mô hình
   cung đã đo. Đây là câu hỏi cần Boss quyết trước khi làm Phase 13,
   không phải câu hỏi của lần launch này.
2. **Mining-mode state machine — chưa có.** Node chưa có đường sản
   xuất block PoW và live transition; `mine` CLI chỉ là demo.
   Đây là bước implementation tiếp theo SAU KHI câu (1) được quyết.

Nghĩa là: duyệt launch Part C = có testnet công khai mới trên luật
B1/B2/B5 đã implement. Không có nghĩa là đào PoW chạy được ngay,
không có nghĩa là mainnet. Đừng duyệt launch với kỳ vọng đào chạy.

## 3. Quyết định cần Boss (5 câu, mỗi câu có đề xuất)

### (a) Duyệt launch mới hay giữ chain 28/11?

- **Đề xuất: duyệt launch.** Chain 28/11 chạy binary cũ, 0 peer
  (kiểm tra gần nhất 30/11 buổi sáng), không đón được node mới
  nào chạy code hiện tại. Giữ nó chỉ giữ một chain chết đứng tên
  "SICASH public testnet".
- Nếu không duyệt: không làm gì cả, chain cũ cứ chạy như hiện tại.

### (b) Chain id mới

- **Đề xuất: `6001401926297059331` (suffix `0x03`).** Lý do như bản
  Phase 11a: signature chỉ ràng buộc bằng chain id, tái dùng id cũ
  với genesis khác là mở cửa replay cross-chain. Đây là code change
  (thêm constant + pinning test), không phải sửa config.

### (c) Host bootstrap

- **Đề xuất: cùng host `147.5.119.52` (Oracle Toronto, micro
  `sicash-bootstrap`), wipe data directory cũ rồi deploy lại.**
  Đây là host duy nhất đã có, SSH đã do Muse quản lý, không tốn
  thêm tiền (zero-spend giữ nguyên). Host khác = quyết định mới,
  chưa có host nào khác sẵn.
- Ai vận hành cũng phải wipe data dir cũ: chain mới không được
  tái dùng state cũ.

### (d) Số phận chain cũ

- **Đề xuất: dừng bootstrap cũ khi bootstrap mới lên.** Hai chain
  không được cùng mang tên "SICASH public testnet" một lúc — người
  ngoài sẽ join nhầm chain chết. File genesis + địa chỉ cũ giữ
  nguyên trong repo làm lịch sử, chỉ dừng node.

### (e) PoW block reward amount/source — KHÔNG cần quyết cho launch này

- **Đề xuất: để riêng, quyết trước Phase 13** (mining state machine).
  Launch Part C không chờ câu này. Khi Boss quyết, chỉ cần chọn
  nguồn (từ pool hay phát hành riêng) + con số, rồi mới làm state
  machine. Ghi rõ để khỏi nhầm: không có quyết định này thì đào PoW
  vẫn chưa chạy được dù testnet mới đã lên.

## 4. Các bước launch (sau khi Boss duyệt a–d)

Giữ nguyên thứ tự bản Phase 11a, cập nhật 2 điểm:

1. Code: thêm constant chain-id `...9331` + pinning test; sửa
   `make-public-genesis.sh` sang id mới; `cargo test` phải pass.
   (Kiểm tra thêm của người implement: genesis sinh ra phải mang
   đúng genesis params Phase 12 — epoch 1.440 block, pool 14.384/
   ngày, halving 730 epoch — vì các param này đã commit vào state
   root, sai là chain mới đã sai từ genesis.)
2. Build binary Phase 12, ghi đúng commit (`852c141` trừ khi có
   commit mới sau đó); ghi vào launch record.
3. Trên host bootstrap: wipe data dir cũ, deploy binary,
   `init --chain-id <new-id> --faucet`, sinh genesis bằng
   `scripts/make-public-genesis.sh` từ key validator thật.
4. Validate genesis như generator làm + chạy
   `scripts/phase11-genesis-check.sh` trên input launch đã ghi.
5. Start bootstrap; xác nhận finalize một mình (single validator =
   100% stake finalize solo — đã chứng minh local ở Phase 11 item 9).
6. Publish như chain MỚI (không phải update chain cũ): file genesis
   mới (giữ `genesis-launch-2026-11-28.txt` làm lịch sử), địa chỉ
   bootstrap mới (sửa `docs/testnet/bootstrap.txt`), chain id, địa
   chỉ faucet. Announce token testnet vô giá trị, không có mainnet.
7. Verify từ ngoài: node thứ hai trên máy khác join qua bootstrap
   đã publish, cùng height + state root (`docs/testnet/JOIN.md`).
8. Xác nhận ít nhất một external validator bond + propose được —
   nếu không, validator set không bao giờ lớn hơn set tạm ban đầu.
9. Monitoring hàng ngày (`docs/testnet/MONITORING.md`).

## 5. Cái gì KHÔNG có trong lần launch này

- Không mainnet, không ngày mainnet, không genesis mainnet.
  B1 fair-launch bootstrap vẫn chưa giải xong và vẫn chặn mainnet
  (ADR-047).
- Không đào PoW (xem §2), không migration, không carry-over token/
  validator từ chain 28/11.
- Không tốn thêm tiền, không host mới, không đụng bootstrap live
  cho tới khi Boss duyệt.

## 6. Thứ tự sau launch

Theo proposal-next-directions (thứ tự A→E): A modelling xong,
B implementation xong (Phase 12). C là launch này. Sau C là
D (việc nhỏ: G4, G1–G3, Q-09, Q-19, Q-15) rồi E (independent
review — cửa chính chặn mainnet). Quyết định reward PoW (§2)
là input cho Phase 13 (mining state machine), làm song song
hoặc sau D đều được, Boss chọn.
