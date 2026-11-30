## D-20261130-grouped-aggregates · Tổng hợp đầy đủ cho `Grouped` của lớp `db` (K1) — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `Grouped` (lớp `autoxide_kernel::db`) có thêm `having(Having<R>)`, `order_by_agg_asc/desc(Agg)`,
`limit`, `group_by_expr(Expr)`, `count_groups()` và `page_ranked(rank, tie, request)` — đúng danh
sách K1 của `docs/research/clusters-4-7.md` mục 5.1. Các lựa chọn:

- `Having<R>` là kiểu riêng (không dùng lại `Cond<R>`), tạo từ `Agg::{eq, ne, gt, gte, lt, lte}` và ghép bằng
  `all/any/with/!`: tổng không lọt vào `WHERE` được, lỗi bắt lúc biên dịch.
- `page_ranked`: `order=asc` là hạng 1 trước (tổng lớn nhất trước, cùng tổng thì khoá nhóm tăng dần), `desc` đảo
  hẳn — đúng thứ tự `analytics` và `orders` đang trả client (danh sách có thứ tự tự nhiên, `NaturalOrderPageQuery`
  mặc định `asc`). Keyset qua `HAVING (tổng < n) OR (tổng = n AND khoá > k)`, lấy `limit + 1` nhóm; `total` là
  `count_groups`. Kernel tự nối `rank` và `tie` vào CUỐI danh sách chọn và đọc chúng ở hai chỉ số đó (kiểu `Out`
  của người gọi không đổi, số thứ tự của các mục cũ cho `GROUP BY 2` cũng không), nên người gọi không thể đọc nhầm
  cột khi dựng con trỏ. Câu phải nhóm theo đúng MỘT cột và `tie` là cột đó (không thêm cột hay `group_by_expr`: khoá
  phụ phải duy nhất theo nhóm), và chưa có order/limit — kể cả đặt trên `Find` trước `select` (cờ `shaped` của
  `Find` chuyển sang `Grouped`) — sai thì `Error::internal` trước khi chạy (cột ngoài `GROUP BY` thì SQLite vẫn chạy, Postgres lỗi: chặn chung để hai bên như nhau). Con trỏ là
  `text_key_cursor("rank:<cột khoá>:<chiều>:<16 hex đầu SHA-256 của biểu thức tổng>", "[tổng, giá trị khoá]")`: con
  trỏ của bảng xếp hạng khác, hay chiều khác, là 422; khoá sai kiểu hay chữ chứa NUL cũng 422 (D-157). Khoá nhóm là
  `GroupKey` (sealed: mọi `SortKey` cộng `Uuid`, không `Option` — `NULL` làm keyset sai trên một bên). Nhóm theo biểu
  thức (`group_by_expr`) liệt kê được, không phân trang xếp hạng được.
- `group_by_expr` nhóm theo **số thứ tự** của biểu thức trong danh sách chọn (`GROUP BY 2`) khi biểu thức đó được
  chọn: biểu thức có giá trị gắn (`CASE … THEN $1`, `COALESCE(x, $2)`) sinh tham số khác nhau ở `SELECT` và
  `GROUP BY`, Postgres coi là hai biểu thức khác và báo lỗi; SQLite thì không — số thứ tự chạy trên cả hai.
  Biểu thức không được chọn thì nhóm theo chính nó. `Expr` là `Selectable` (bản chung, thêm cùng K2 ở #696).
- `count_groups` = `SELECT COUNT(*) FROM (<câu nhóm, bỏ ORDER BY/LIMIT>) AS groups`; câu con giữ `WHERE` có bộ lọc
  khách của handle, nên chốt chặn lúc chạy (D-20261128-tenant-runtime-guard) thấy và chấp nhận nó như mọi câu khác.

Lý do: bước 71 G1/G2 — `analytics`, `orders`, `catalog`, `reporting`, `compliance` đang viết tay đúng các mẫu này bằng
sea-query (`reports.rs` của `analytics` và `orders`); không có chúng trong kernel thì năm module không rời SeaORM được.
Không lộ kiểu sea-query trong chữ ký (`stable-signatures`).

Đã cân nhắc: dùng lại `Cond<R>` cho `HAVING` (gọn hơn nhưng cho phép đặt tổng vào `WHERE`, lỗi chỉ lộ lúc chạy);
để người gọi đọc tổng và khoá bằng hai closure `rank_of` / `tie_of` (bản đầu của PR này; kiểm độc lập chỉ ra đọc
nhầm cột thì con trỏ sai và nhóm bị bỏ im lặng — nối vào cuối danh sách chọn thì `Out` không đổi nên không còn lý do
giữ closure); đặt bí danh cho
mọi mục chọn để `GROUP BY <bí danh>` (Postgres ưu tiên tên cột đầu vào khi trùng tên — dễ sai âm thầm); `Uuid` thành
`SortKey` (mở thêm `page_by` theo UUID, trùng `page`).

Ghi thêm: giá trị gắn trong biểu thức `rank` nằm trong tên con trỏ, nên giá trị theo request (khoảng thời gian) đặt ở
`filter`, không ở `rank`. `count_groups` không `group_by` đếm cả danh sách chọn là một nhóm, như SQL (1 kể cả khi bảng
rỗng).
