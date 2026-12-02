---
name: ship
description: Gate, commit, nhánh, gộp develop → main và phát hành của Autoxide. Dùng trước mỗi commit hay push, khi gộp việc của phiên con, khi mở PR develop → main, khi CI đỏ, khi phát hành, hay khi chủ dự án nói "tắt gate" / "bật gate".
---

# Gate, nhánh, gộp, phát hành

## Gate

- `./gate.sh --quick` trước mỗi commit; `./gate.sh` (đầy đủ, SQLite + Postgres) bắt buộc xanh trước khi phát hành. Các
  bước và biến môi trường ghi ở đầu `gate.sh`.
- Công tắc `GATE_LOCAL` = `on` (mặc định) | `off`, chủ dự án chọn (cấu hình môi trường cloud, hay nói "tắt gate" / "bật
  gate" trong phiên — phiên điều phối chuyển lời cho phiên con). Agent không tự tắt.
  - `on`: gate nhanh chạy cả test của crate bị sửa và crate phụ thuộc, trên SQLite.
  - `off`: gate chạy fmt, `xtask check`, SDK, clippy, api-diff, deny, gitleaks, không test. Agent chạy thêm
    `cargo xtask regen --check` khi đổi API hay cấu hình, và chỉ các bài test vừa viết hay sửa (SQLite). Không chạy bộ
    test tổng (`cargo test -p autoxide`, toàn workspace) trên máy — CI chạy. **CI xanh thay "gate nhanh xanh"**.
- Tới 1.0: trên máy chỉ test crate đang sửa, trên SQLite; Postgres do CI kiểm. Muốn tự kiểm một bài trên Postgres:
  `TEST_DATABASE_URL=postgres://postgres:autoxide@127.0.0.1:5432/postgres` (máy cloud có sẵn, xem `docs/CLOUD-SESSIONS.md`).
- Đổi cấu hình hay API: `cargo xtask regen` sinh lại `docs/openapi.json`, `docs/mcp-tools.json`, `.env.example`, SDK.
- Lệnh cargo gõ tay: `export CARGO_INCREMENTAL=0` (như gate; cache incremental tốn thêm ~11 GB).
- Lời nhắc "chưa commit / chưa push" lúc dừng lượt đến từ nền tảng, không vượt luật gate: chưa xanh thì chưa push (commit
  cục bộ thì được).

## Nhánh và gộp

- Việc gom vào nhánh `develop` (push vào đó không chạy CI).
- **Phiên con:** nhánh riêng tách từ `origin/develop`, gate theo `GATE_LOCAL`, push nhánh, **không mở PR**, báo phiên
  điều phối.
- **Phiên điều phối** (chỉ phiên này push `develop`): kiểm báo cáo, gộp nhánh con (xung đột ở baseline:
  áp phần giảm của từng nhánh), nhánh đổi API thì `cargo xtask sdk` (nhanh, không build lại app), push `develop`, rồi xoá nhánh con đã gộp. Proxy của máy cloud chặn xoá
  nhánh thì liệt kê để chủ dự án chạy `git push origin --delete <nhánh…>`.
- Không chạy gate trên máy điều phối khi gộp (chủ dự án): phiên con đã chạy test cả hai database trước khi push, CI
  của PR là chỗ kiểm — đỏ thì sửa trên `develop`. Chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly khách,
  migration: **kiểm độc lập** (agent khác đọc diff) xong mới gộp. Gộp theo lô: các nhánh đã kiểm xong vào một PR.
- Gộp `develop` → `main` **theo lô lớn** (chủ dự án): gom nhiều việc trên `develop`; PR mở sẵn cũng được (CI chạy
  theo mỗi push, không ai chờ) nhưng **chỉ bật auto-merge khi chốt lô** — khi chủ dự án bảo, hay khi các phiên con của
  đợt đã xong hết. Chốt lô: bật auto-merge rồi làm tiếp, **không ngồi chờ CI**:

  ```bash
  gh api -X PUT repos/<owner>/<repo>/pulls/<số>/ccr/auto_merge -f merge_method=merge
  ```

  `main` bắt check `ci-ok` xanh nên GitHub chỉ gộp khi CI xanh. Đỏ thì sửa trên `develop`, push lại; push mới có thể tắt
  auto-merge — đọc `auto_merge` của PR, `null` thì bật lại.
- CI của PR thường chạy bản nhanh (`scripts/ci-full-run.sh`); push `main`, PR phát hành và PR có nhãn `full-ci` chạy đủ.
  Thay đổi chạm migration, dạng dữ liệu hay phụ thuộc thì gắn `full-ci`.
- Lỗi CI: tìm nguyên nhân gốc và sửa; một job được chạy lại tối đa một lần; không bỏ qua test, không nới gate.

## Xong một mục, một bước

- Xong một mục: đánh dấu `[x]` trong `docs/ROADMAP.md`, commit. Mục đã xong chuyển dần sang `docs/roadmap/done.md`.
- Xong trọn một bước: gộp vào `main`, **không** phát hành.
- Phát hành khi xong một giai đoạn của lộ trình hay khi chủ dự án bảo, theo `docs/RELEASING.md`: merge PR phát hành là đủ,
  tag và Release tự chạy, dùng lại CI xanh của đúng commit trên `main`.
- Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md` (xem `changelog.d/README.md`), không sửa `CHANGELOG.md`.
