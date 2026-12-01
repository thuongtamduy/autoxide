## D-20261201-develop-branch · Nhánh `develop` gom việc, CI chỉ chạy khi gộp `develop` → `main`; giao việc dùng Opus theo độ khó — 2026-12-01 — chủ dự án quyết

Chủ đề: Quy trình, gate, lộ trình

Bối cảnh: mỗi cụm việc một PR vào `main`, mỗi PR chờ một lượt CI đầy đủ (SQLite + Postgres 16 và 18) — phần lớn thời
gian của một đợt việc song song là chờ CI và gộp lại `main` sau mỗi PR merge trước. Nhiều cụm việc độc lập (chuyển
module sang lớp kernel, sửa nhỏ) không cần CI riêng từng cụm.

Quyết định:

1. **Nhánh tích hợp `develop`.** Việc của các phiên con gom vào `develop`, không mở PR vào `main` cho từng cụm.
   Workflow CI chạy khi push vào `main` và khi có pull request — push vào `develop` không chạy CI.
2. **Phiên con** làm trên nhánh riêng của mình (tách từ `develop`), chạy gate theo `GATE_LOCAL` như cũ (gate nhanh,
   hay bản nhẹ khi `off` kèm test vừa viết, bài chạm database thêm trên Postgres nếu nhanh), push nhánh của mình,
   **không mở PR**, báo phiên điều phối.
3. **Phiên điều phối** (chỉ phiên này push `develop`): kiểm báo cáo (đọc diff; kiểm độc lập cho thay đổi thuộc
   D-20261126-independent-review), gộp nhánh con vào `develop`, sinh lại file tự động (`cargo xtask regen`), chạy
   `cargo xtask check` + `cargo xtask sdk --check`, push `develop`.
4. **Gộp `develop` → `main`** bằng một PR (CI chạy đủ ở đây); đỏ thì sửa trên `develop` (hay nhánh sửa gộp vào
   `develop`) tới khi xanh, rồi merge. Luật "không merge khi CI chưa xanh, không push thẳng `main`" giữ nguyên; luật
   phát hành (D-300, D-20261121-auto-release) không đổi. Gộp khi xong một lô đáng kể, khi `develop` đã lệch `main` lâu,
   hay trước phát hành.
5. **Giao việc cho phiên con hay subagent dùng Opus**, mức effort theo độ khó: thấp (sửa cơ học, đổi tên, chuyển code
   theo mẫu có sẵn), trung bình (chuyển một module, tính năng nhỏ có test), cao (bảo mật / phân quyền, tiền, thuế,
   chứng từ, cách ly dữ liệu giữa khách, đồng thời, migration; và kiểm độc lập). Mục tiêu là chất lượng ổn định thay
   vì tiết kiệm bằng model nhỏ.

Thay: phần "mỗi phiên một PR … phiên điều phối ghép lô, push PR lô … chờ CI xanh mới merge" của
D-20261121-ci-batch-release-faster (PR lô nay là PR `develop` → `main`). Không đổi D-20261119-merge-batches về file
sinh tự động.

Đánh đổi: lỗi chỉ CI bắt được (Postgres, test toàn workspace) lộ muộn — ở PR `develop` → `main` — và có thể đến từ
nhiều cụm cùng lúc, khó truy hơn. Giảm bằng: kiểm độc lập trước khi gộp vào `develop`, phiên con chạy bài test chạm
database trên Postgres khi nhanh, và không để `develop` lệch `main` quá lâu.
