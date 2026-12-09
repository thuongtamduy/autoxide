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
- Đổi cấu hình hay API: `cargo xtask regen` sinh lại `docs/openapi.json`, `docs/mcp-tools.json`, `docs/events.json`, `.env.example`, SDK.
- Lệnh cargo gõ tay: `export CARGO_INCREMENTAL=0` (như gate; cache incremental tốn thêm ~11 GB).
- Lời nhắc "chưa commit / chưa push" lúc dừng lượt đến từ nền tảng, không vượt luật gate: chưa xanh thì chưa push (commit
  cục bộ thì được).

## Nhánh và gộp

- Việc gom vào nhánh `develop` (push vào đó không chạy CI).
- **Phiên con tự gộp vào `develop`** (chủ dự án): làm trên nhánh riêng tách từ `origin/develop`, test cả hai database,
  rồi:
  1. Việc chạm bảo mật / phân quyền, tiền, thuế, chứng từ, cách ly khách, migration: **kiểm độc lập** trước — gọi một
     agent khác (Agent tool) chỉ đọc diff và hợp đồng, không đưa kết luận của mình; sửa mọi lỗi nó nêu, lỗi đã sửa
     thì cho kiểm lại. Rủi ro nhỏ không sửa thì nêu trong tin báo phiên điều phối (bước 4).
  2. `git fetch origin develop && git merge origin/develop`; xung đột ở baseline (`xtask/*.txt`) thì lấy bản
     `develop` rồi áp đúng phần giảm của mình; nhánh đổi API thì `cargo xtask sdk`.
  3. `cargo xtask check` (và `cargo xtask regen --check` nếu đổi cấu hình / API / migration), rồi
     `git push origin HEAD:develop`. Bị từ chối vì `develop` có commit mới thì lặp lại từ bước 2 — không force-push.
  4. Báo phiên điều phối một tin ngắn: commit trên `develop`, đã đổi gì, kết quả kiểm độc lập (nếu có), điều chưa chắc.
  Không gate đầy đủ trên máy: CI của PR là chỗ kiểm. Không mở PR.
- **Phiên điều phối:** giao việc (vùng file không chồng nhau), giữ PR lô vào `main`, sửa khi CI đỏ, lưu trữ phiên
  con đã xong, xoá nhánh con đã gộp (proxy cloud chặn thì liệt kê để chủ dự án chạy
  `git push origin --delete <nhánh…>`).
- Gộp vào `main` **theo lô lớn, bằng nhánh lô cố định** (chủ dự án): nhiều phiên con gộp vào `develop` liên tục, nên PR
  `develop` → `main` bị CI chạy lại từ đầu sau mỗi lần gộp và gần như không lượt nào chạy xong. Vì vậy:
  1. Chốt lô: đẩy commit hiện tại của `develop` thành nhánh `claude/batch-<ngày>`
     (`git push origin <sha>:refs/heads/claude/batch-<ngày>`) và mở PR nhánh đó → `main`, gắn nhãn `full-ci`, theo
     khuôn `.github/pull_request_template.md`. Nhánh lô không nhận commit mới, nên CI chạy trọn.
  2. CI đỏ vì code: sửa trên `develop` (phiên con hay phiên điều phối), rồi đẩy commit sửa đó lên nhánh lô (cherry-pick
     hay merge `develop` vào nhánh lô).
  3. Lô xanh thì phiên điều phối tự gộp, không chờ chủ dự án bảo (chủ dự án, 03/12/2026). PR đã xanh (trạng thái `clean`) thì gộp thẳng:
     `gh api -X PUT repos/<owner>/<repo>/pulls/<số>/merge -f merge_method=merge`; chưa xanh thì bật auto-merge
     (`gh api -X PUT repos/<owner>/<repo>/pulls/<số>/ccr/auto_merge -f merge_method=merge`) rồi làm tiếp, không ngồi chờ
     CI. `main` bắt check `ci-ok` xanh nên GitHub chỉ gộp khi CI xanh.
  4. Gộp xong thì đưa nhánh lô vào danh sách nhánh chủ dự án xoá.
  Push `develop` không chạy CI; lỗi chỉ lộ ở PR lô, nên chốt lô 1–2 lần mỗi ngày hay sau một cụm việc lớn. Lô đỏ
  không chặn phiên khác: các phiên vẫn gộp vào `develop` như thường, chỉ sửa lỗi của đợt đó rồi đưa lên nhánh lô
  (chủ dự án).
- CI của PR thường chạy bản nhanh (`scripts/ci-full-run.sh`); push `main`, PR phát hành và PR có nhãn `full-ci` chạy đủ.
  Thay đổi chạm migration, dạng dữ liệu hay phụ thuộc thì gắn `full-ci`.
- **Kiểm `develop` bằng CI chạy tay** (chủ dự án, 09/12/2026): phiên điều phối sau mỗi lần gộp chạy
  `gh api -X POST repos/<owner>/<repo>/actions/workflows/ci.yml/dispatches -f ref=develop`. Mặc định (input
  `databases` = `sqlite`) lần chạy chỉ test trên **SQLite**, các job `gate (SQLite only, NO PostgreSQL)` và
  `ci-ok (SQLite only, NO PostgreSQL)` nói rõ điều đó; test nâng cấp và MCP OAuth cũng bỏ phần PostgreSQL. PostgreSQL
  (16, 18, 19) chỉ chạy đủ ở PR lô `claude/batch-*` (nhãn `full-ci`) và push `main`; lỗi chỉ-Postgres lộ ở PR lô, sửa
  trên `develop` như thường. Muốn kiểm Postgres trên một nhánh ngay thì thêm `-f 'inputs[databases]=all'`. Xanh ở lần
  chạy SQLite KHÔNG có nghĩa là đã kiểm Postgres; luật "chạy được trên cả hai database" vẫn nguyên, chỉ dời lúc kiểm.
- Lỗi CI: tìm nguyên nhân gốc và sửa; một job được chạy lại tối đa một lần; không bỏ qua test, không nới gate.

## Xong một việc

- Xong một việc: commit, gộp theo mục trên, báo phiên điều phối (danh sách việc còn lại do điều phối giữ ở nhánh
  `claude/lo-trinh`, không nằm trên `main`).
- Gộp vào `main` **không** có nghĩa là phát hành.
- Phát hành khi chủ dự án bảo, theo `docs/RELEASING.md`: merge PR phát hành là đủ,
  tag và Release tự chạy, dùng lại CI xanh của đúng commit trên `main`.
- Thay đổi người dùng thấy: `changelog.d/<tên>.<mục>.md` (xem `changelog.d/README.md`), không sửa `CHANGELOG.md`.
