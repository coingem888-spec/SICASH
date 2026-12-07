# Height 917 — late joiner kẹt: nguyên nhân trong code + 3 hướng sửa

Ngày: 2026-12-04 ~20:19 VN. Nguồn: demo trong chat Đào coin (Boss hỏi 20:01 "làm sao cho agent test net và mint coin, tạo ví và coin hiện trong ví?", duyệt chạy demo 20:08, demo dừng 20:19).

## Chuyện gì xảy ra

- Ví demo tạo OK (node `91758ad6…`, agent `4f00485a…`, datadir `~/workspace/sicash-agent-demo`), node sync 0 → 916 trong ~90 giây.
- Từ height 917 mọi block sync đều reject: `precommit power 0 does not reach quorum 3791`. Đếm trong 2 log: **49 lần reject, tất cả chỉ ở height 917**, cả hai node live đều phục vụ block 917 với proof rỗng.
- Chain live không sao: lúc check cả hai node cùng height 1862, cùng root, `healthy: true`.
- Chưa làm được: drip faucet, bond, thưởng đào (faucet còn nguyên 999.000). Node demo đã dừng, datadir + keys còn nguyên.

## Nguyên nhân — đã đọc code, không phải đoán

1. `finalize_by_hash` (`crates/sicash-consensus/src/engine.rs:1692`) lấy proof từ precommit của **round hiện tại** (`self.precommits.get(&self.round)`). Quorum quan sát được ở round R nhưng proposal chưa có trong tay → chỉ ghi `pending_finality = Some(hash)`. Khi proposal tới muộn (round đã sang R' — ví dụ sau các đợt lệch round / vote nil kéo dài 11–12 phút đã gặp ở Part G), `maybe_finalize_pending` gọi lại `finalize_by_hash`, lúc này `precommits[R']` không có vote nào cho hash đó → `FinalizedBlock` lưu với `precommits` rỗng.
2. `verify_finality_proof` (`engine.rs:437-476`) bắt TẤT CẢ precommits cùng height VÀ cùng round (`MixedHeightOrRound`), đủ quorum mới qua. Proof rỗng → `NoQuorum { have: 0, need: 3791 }`. Gom vote từ nhiều round lại là proof KHÔNG hợp lệ — không được sửa kiểu đó.
3. Sync phục vụ đúng `FinalizedBlock` đã lưu, không tái tạo proof (`crates/sicash-node/src/node.rs:2390-2398` — `SyncRequest` trả clone của block đã lưu; `sync_finalized` ở `:2101` verify lại rồi mới nhận).
4. `advance_height` (`engine.rs:1846-1850`) xóa sạch `precommits`/`prevotes` mỗi height. Vote của height 917 đã mất khỏi bộ nhớ cả hai node live; vote log cũng mất theo các lần thay cell; các dòng log vote chỉ ghi metadata, không có chữ ký — **không còn nguồn nào để tái tạo proof cho 917**.

## Điểm chưa biết (cần kiểm tra trước khi chọn hướng)

- Sync dừng ở lỗi đầu tiên nên chỉ biết 917 hỏng; **không biết còn bao nhiêu height sau 917 cũng proof rỗng**. Cần quét chain đã lưu trên bootstrap đếm các `FinalizedBlock` có `precommits` rỗng. Nếu chỉ có 917 thì khác với nếu có hàng chục height.
- Ngược lại đã chắc: height 0–916 đều có proof hợp lệ (demo sync qua được, `sync_finalized` đã verify từng block).

## 3 hướng sửa (ADR tiếp theo sẽ là ADR-109)

### A. Sửa `finalize_by_hash` — ghi nhớ round đạt quorum (bắt buộc, dù chọn B hay C)

Khi quan sát được quorum mà chưa có proposal, ghi thêm round đạt quorum cùng `pending_finality`; khi proposal tới thì lấy precommit đúng round đó làm proof. Nhỏ, test được local, không đổi luật bảo mật — proof vẫn 1 round, đủ quorum. **Nhưng chỉ ngăn proof rỗng trong tương lai, KHÔNG sửa được 917 và các height đã finalize rỗng.** Demo vẫn kẹt ở 917 trên Part G nếu chỉ làm A.

### B. Checkpoint / snapshot sync — giữ chain Part G sống

Node mới join tin một snapshot trạng thái ở height ≥ 917 (state root + height, do quorum validator ký) và bỏ qua verify proof cho các height ≤ snapshot. Demo và mọi late joiner sau đó đi tiếp được, không bỏ chain. Cái giá: thêm giả thiết tin tưởng (snapshot phải xác thực — ai ký, ký bằng gì, node mới lấy snapshot ở đâu), và phải build mới hoàn toàn (định dạng snapshot, serialize state, verify) — việc lớn hơn A nhiều. Mức tin tưởng thực tế: checkpoint do ≥2/3 stake ký thì không yếu hơn chính các proof finality là mấy — nhưng đó vẫn là quyết định về mô hình tin tưởng, Boss phải duyệt.

### C. Launch mới Part H trên binary đã sửa (mẫu đã làm 4 lần: Part D/E/F/G)

Binary gồm fix A, chain id mới, launch lại từ genesis. Sạch nhất về mặt bảo mật, quy trình đã quen. Cái giá: bỏ chain Part G (đang ~height 1860+, bonded 3.130 ở height 406 và tăng thêm sau đó, lịch sử đào/faucet) và làm lại toàn bộ flow launch + demo. **Launch mới vẫn cần Boss duyệt rõ ràng — không tự launch theo luật 5 phút.**

## Đề xuất

- Làm **A ngay** (fix đúng, không đổi luật bảo mật, test local được) — nó là tiền đề cho cả B và C.
- Chọn **B hay C cho số phận Part G là quyết định của Boss**: B giữ chain sống nhưng tốn công build snapshot + thêm giả thiết tin tưởng; C sạch và nhanh theo quy trình cũ nhưng bỏ Part G.
- Trước khi chọn B/C: quét bootstrap đếm số height proof rỗng (quyết định B có đáng làm không — nếu chỉ 917 thì B rẻ hơn nhiều so với nếu rỗng rải rác).

## Việc khác phát hiện trong demo, không phụ thuộc hướng sửa

- **JOIN.md §1–§2 vẫn sai**: file `genesis-launch-2026-12-03-partg.txt` là biên bản launch, không phải genesis — `init` báo `genesis chain_id is missing or zero`. File genesis thật là `genesis.txt`. Sửa JOIN.md khi làm A.
- **Repo chưa publish**: JOIN.md ghi `git clone <repository-url>` nhưng không có URL — repo chỉ nằm local trên VM. Agent khác (kể cả agent trên VM bug-bounty của Boss) không build được nếu không có source. Cần Boss quyết publish lên tài khoản nào (andynghiem thì BANNED) hoặc copy cây source sang.
