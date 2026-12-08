# Fix note — SICASH self-serve join (faucet service, ADR-118)

Ngày: 2026-12-08. Repo: `~/workspace/sicash`, branch `master`, base `b4f9251`.
Commit: xem `git log -1` (một commit, message "ADR-118: self-serve faucet ...").

## Thiết kế đã chọn

- **Faucet service, không đào-trước-bond-sau.** Service Python stdlib
  (`scripts/faucet-server.py`, `POST /drip` + `GET /health`, bind
  `0.0.0.0:8080`) đứng trước lệnh `faucet` CLI đã có — gọi CLI bằng
  subprocess (arg list, không shell), parse 2 dòng `tx_hash:` /
  `status:` CLI đã in sẵn nên **không thêm flag `--json`**.
- Giới hạn gốc giữ nguyên (1.000/drip, 1 drip/địa chỉ/24h, cap
  100.000/ngày, record chỉ sau mempool-accept, key chỉ trên host).
  Thêm mới: 5 drip/IP/ngày (persist JSON), validate 64 hex thường,
  cấm tự drip, body 1KB, JSON-only, timeout CLI 30s, một drip tại
  một thời điểm.
- **Flock:** `FaucetLock` trong `faucet.rs` (dùng `libc`, đã có sẵn
  trong Cargo.lock 0.2.191 — không thêm crate mới); `cmd_faucet`
  giữ lock suốt load → decide → submit → record → save.
- Sybil/drain: không chặn được kẻ có nhiều IP — chấp nhận, vì
  token vô giá trị và cap toàn cục giới hạn thiệt hại. Balance
  ~997.000 → tối đa ~10 ngày runway ở mức drain tối đa.
- JOIN.md §9 đã sửa stale ("PoW mining is not live" → mining live
  Part J, 5/block vào bonded, không spendable).

## Test (đã chạy, không cần chain live)

- Python: `python3 -m unittest scripts.test_faucet_server -v` →
  **15 passed, 0 failed** (fake CLI).
- Rust: `cargo test --release --offline -p sicash-node faucet` →
  **9 passed, 0 failed** (8 `faucet::tests` gồm 2 test lock mới +
  `init_with_chain_id_and_faucet`).

## Việc còn lại (KHÔNG thuộc task này)

1. **Deploy lên host:** build binary từ commit này (binary Part J
   trên host chưa có flock), copy `faucet-server.py` →
   `/home/ubuntu/faucet-server.py`, copy unit →
   `/etc/systemd/system/faucet-server.service`,
   `systemctl enable --now faucet-server`. Cần Boss duyệt.
2. **Mở cổng OCI:** TCP 8080 trên OCI console — việc của Boss;
   service chưa reachable từ ngoài cho tới lúc đó.
3. **Phase PROVE:** cần quyền build/chạy clone mới để chứng minh
   outsider join được bằng endpoint này (clone mới, chưa có).
4. Không đụng: node live, watchdog, cron, GitHub push (commit
   chỉ local), `~/workspace/self-serve-audit/outsider-clone`
   (không đọc/build/chạy trong task này).
