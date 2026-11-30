## D-20261130-grouped-aggregates · Tổng hợp đầy đủ cho `Grouped` của lớp `db` (K1) — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `Grouped` (lớp `autoxide_kernel::db`) có thêm `having(Having<R>)`, `order_by_agg_asc/desc(Agg)`,
`limit`, `group_by_expr(Expr)`, `count_groups()` và `page_ranked(rank, rank_of, tie, tie_of, request)` — đúng danh
sách K1 của `docs/research/clusters-4-7.md` mục 5.1. Các lựa chọn:

- `Having<R>` là kiểu riêng (không dùng lại `Cond<R>`), tạo từ `Agg::{eq, ne, gt, gte, lt, lte}` và ghép bằng
  `all/any/with/!`: tổng không lọt vào `WHERE` được, lỗi bắt lúc biên dịch.
- `page_ranked`: `order=asc` là hạng 1 trước (tổng lớn nhất trước, cùng tổng thì khoá nhóm tăng dần), `desc` đảo
  hẳn — đúng thứ tự `analytics` và `orders` đang trả client (danh sách có thứ tự tự nhiên, `NaturalOrderPageQuery`
  mặc định `asc`). Keyset qua `HAVING (tổng < n) OR (tổng = n AND khoá > k)`, lấy `limit + 1` nhóm; `total` là
  `count_groups`. Con trỏ là `text_key_cursor("rank:<cột khoá>", "[tổng, giá trị khoá]")`; khoá sai kiểu là 422.
  Khoá nhóm là `GroupKey` (sealed: mọi `SortKey` cộng `Uuid`, không `Option` — `NULL` làm keyset sai trên một bên).
  `rank_of` / `tie_of` đọc hai giá trị từ dòng như `sort_of` của `page_by`, không tự chèn cột vào danh sách chọn.
- `group_by_expr` nhóm theo **số thứ tự** của biểu thức trong danh sách chọn (`GROUP BY 2`) khi biểu thức đó được
  chọn: biểu thức có giá trị gắn (`CASE … THEN $1`, `COALESCE(x, $2)`) sinh tham số khác nhau ở `SELECT` và
  `GROUP BY`, Postgres coi là hai biểu thức khác và báo lỗi; SQLite thì không — số thứ tự chạy trên cả hai.
  Biểu thức không được chọn thì nhóm theo chính nó. `Expr` vì vậy cũng là `Selectable`.
- `count_groups` = `SELECT COUNT(*) FROM (<câu nhóm, bỏ ORDER BY/LIMIT>) AS groups`; câu con giữ `WHERE` có bộ lọc
  khách của handle, nên chốt chặn lúc chạy (D-20261128-tenant-runtime-guard) thấy và chấp nhận nó như mọi câu khác.

Lý do: bước 71 G1/G2 — `analytics`, `orders`, `catalog`, `reporting`, `compliance` đang viết tay đúng các mẫu này bằng
sea-query (`reports.rs` của `analytics` và `orders`); không có chúng trong kernel thì năm module không rời SeaORM được.
Không lộ kiểu sea-query trong chữ ký (`stable-signatures`).

Đã cân nhắc: dùng lại `Cond<R>` cho `HAVING` (gọn hơn nhưng cho phép đặt tổng vào `WHERE`, lỗi chỉ lộ lúc chạy);
tự chèn tổng và khoá vào danh sách chọn của `page_ranked` (đổi kiểu `Out` của người gọi, khó đọc); đặt bí danh cho
mọi mục chọn để `GROUP BY <bí danh>` (Postgres ưu tiên tên cột đầu vào khi trùng tên — dễ sai âm thầm); `Uuid` thành
`SortKey` (mở thêm `page_by` theo UUID, trùng `page`).
