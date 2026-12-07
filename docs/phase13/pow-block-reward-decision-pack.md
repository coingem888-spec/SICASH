# PoW block reward — decision pack (Phase 13 gate)

**Ghi chú (2026-11-30): ADR-089 supersedes this pack's 2.5/block recommendation — Boss chose 5/block from the daily pool, PoW phase only.**

Ngày: 2026-11-30. Trạng thái: CHƯA quyết — chỉ là đề xuất để Boss chọn, không phải quyết định.
Nguồn: `docs/phase12/payout-statement.md`, `PROTOCOL_SPEC.md §16.5`, `OPEN_QUESTIONS.md`
(B1 cơ chế ADR-061–064, tham số ADR-080; B5 ADR-073–079; pool/halving ADR-069–071).

## Đã chốt — không cần quyết lại

- Block reward: BONDED, không bao giờ spendable, settle ngay trong block, không bị burn.
  Đủ bonded 1.000 → thành validator active. Bonded (auto-bond + bond tay) đều đếm vào S.
- Point reward: 1 claim verified = 1 điểm, trả ở epoch e+3, pool 14.384/ngày era 0,
  halving mỗi 730 epoch, cap 21M (tổng thật 20.996.990). Burn 500/solution, từ epoch 4.
- Transition: S = 100.000 bonded HOẶC height H = 43.200 block (30 ngày), cái nào trước.
- Block target 60s → 1.440 block/ngày.

## Khung quyết định — câu này nhỏ hơn vẻ ngoài

PoW chỉ tồn tại tới lúc transition, tối đa 30 ngày, và tổng phát hành PoW bị chặn
bởi S = 100.000. Dưới phương án A (lấy từ pool), toàn bộ PoW bootstrap tốn tối đa
~100.000 = **0,48% tổng cung**. Đây không phải quyết định về lạm phát dài hạn.

Hai câu Boss cần trả lời:
1. **Nguồn:** lấy từ pool hàng ngày (cap 21M nguyên vẹn) hay phát hành riêng ngoài pool?
2. **Số lượng:** mỗi block bao nhiêu?

## Ba phương án (số đã tính, era 0, target 10 solution/epoch)

| | A — share của pool | B — phát hành riêng | C — 0, chỉ point reward |
|---|---|---|---|
| Nguồn | pool 14.384/ngày chia ra | ngoài pool, cộng thêm | không có block reward |
| Ví dụ | p = 25% → **2,5/block** | **10/block** cố định | 0/block |
| PoW phát hành/ngày | 3.596 | 14.400 | 0 |
| Ngày tới S = 100.000 (chỉ nhờ PoW) | **27,8** (vừa kịp trước H 30 ngày) | 6,9 | không bao giờ — chờ bond tay |
| Ngày 1 thợ tới bond 1.000: 1 thợ / 10 thợ / 100 thợ | 0,3 / 2,8 / 27,8 | 0,07 / 0,7 / 6,9 | — (phải kiếm điểm rồi bond tay) |
| Point reward/điểm era 0 (@10 solution) | 1.079 (net sau burn 500: +579) | 1.438 (net +938) | 1.438 (net +938) |
| Cap 21M | nguyên vẹn | **vỡ** — 30 ngày thêm 432.000 (~2% cap) trừ khi cắt pool bù | nguyên vẹn |
| Động lực đào | vừa đủ | mạnh nhất | yếu nhất — đào chỉ vì muốn làm validator |

Biến thể của A để tham chiếu: p = 10% → 1/block, tới S sau 69,5 ngày (H sẽ nổ trước,
transition xảy ra khi bonded < S); p = 50% → 5/block, tới S sau 13,9 ngày, nhưng
point/điểm còn 719 (net +219 sau burn — vẫn dương nhưng mỏng).

## Hai lưu ý không nằm trong bảng

- **Block reward không trả được burn.** Burn trừ từ số dư spendable, reward thì bonded.
  Thợ mới tay trắng vẫn phải kiếm điểm trước: epoch 0–3 burn đang treo, điểm kiếm
  được settle ở e+3 thành spendable rồi mới trả burn từ epoch 4. Cơ chế bootstrap epoch
  (ADR-066) đã lo chuyện này — tăng block reward không giải quyết nó.
- **Halving không ảnh hưởng PoW.** Transition tối đa 30 ngày nên PoW chỉ sống ở era 0.
  Nếu chọn A thì phần PoW cứ halving cùng pool cho nhất quán, thực tế không tới lượt.

## Đề xuất: A, p = 25% (2,5/block)

1. Cap 21M nguyên vẹn — không phải sửa lại supply accounting Phase 11 đã verify.
2. S đạt được chỉ nhờ đào, ~28 ngày, vừa kịp trước H — transition xảy ra vì thợ đào
   đã bond đủ, không phải vì hết giờ.
3. Point economy vẫn rõ ràng có lãi (1.079 vs burn 500), thợ làm task không bị bóp.
4. Onboarding đủ nhanh: 10 thợ chia đều thì ~3 ngày mỗi người đủ bond 1.000.

Boss vẫn sửa được p sau này — nhưng sửa sau khi PoW đã live thì phải qua hard fork
luật phát hành, nên chọn ngay từ đầu vẫn rẻ hơn.

## Sau khi Boss chọn

Phase 13 mới bắt đầu được: mining-mode state machine + live transition + nối số
reward vào `credit_block_reward`. File này không đổi code, không đụng chain live
(Part C testnet BFT hiện tại vẫn chạy, epoch 4, burn đã hiệu lực).
