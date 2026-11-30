## D-20261130-db-small-exprs · Lớp `db`: `Expr::coalesce` lấy kiểu của giá trị dự phòng, upsert có biểu thức, tìm chuỗi nguyên văn, múi giờ lệch cố định — 2026-11-30 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: cài K2 của `docs/research/clusters-4-7.md` (mục 5.1) như sau.

1. `Expr::coalesce(value, fallback)`: `value` là `Expr<R, Option<V>>` (hay cột nullable), kết quả **mang kiểu của
   `fallback`** — `V` khi dự phòng không NULL (đọc ra không `Option`), `Option<V>` khi dự phòng có thể NULL (để
   `set_expr` vào chính cột nullable: `SET first_order_at = COALESCE(first_order_at, :x)`). Trait niêm phong
   `db::Fallback<V>` cài cho `V` và `Option<V>`. `Expr` cài `Selectable` (dùng trong `SELECT`).
   So sánh: `Expr::{eq, ne, gt, gte, lt, lte}(other: impl Into<Expr<R, U>>) -> Cond<R>` — vế phải là biểu thức,
   cột hay hằng (`Expr::value(x)`), **một cách** cho cả "so với giá trị" lẫn "so hai cột / phép tính của cùng record"
   (`available <= reorder_point`, `allocated < quantity - released` của `inventory`); gộp nguồn gốc subquery của hai
   vế. Trait niêm phong `db::Comparable<T>` cho phép `T` với `T`, `Option<T>` với `T` và ngược lại; `NULL` ở vế nào
   cũng không khớp (ngữ nghĩa SQL, kể cả `ne`), giống nhau hai database. `Col::eq(value)` giữ nguyên (hằng trên cột).
2. Upsert có biểu thức là hàm riêng `Insert::on_conflict_set(target, [R::X.set_to(expr)…])` bên cạnh
   `on_conflict_update` (chép `excluded.x`), không gộp làm một: `set_to` chỉ có trên cột `Settable` (không bao giờ
   `tenant_id`), cột trong biểu thức đọc dòng đang có. Luật khách giống `on_conflict_update`: handle theo khách thêm
   `DO UPDATE … WHERE <bảng>.tenant_id = <khách>`, dòng bị bỏ qua vì thuộc khách khác thành `db.unique_violation`
   (cả lô rollback), subquery của handle khác trong biểu thức bị từ chối.
3. `Col<R, String>::{contains_verbatim, starts_with_verbatim}`: phân biệt hoa thường và dấu, `%`/`_`/`\` là ký tự
   thường, giống nhau trên hai database. Chỉ `LIKE … ESCAPE` thì SQLite bỏ qua hoa thường ASCII, nên kernel thêm một
   điều kiện cả hai database tính như nhau: `REPLACE(cột, text, '') <> cột` (chứa) và `SUBSTR(cột, 1, n) = prefix`
   (bắt đầu bằng; `n` số ký tự, tham số `i32` vì Postgres chỉ có `substr(text, integer, integer)`). Phần `LIKE` giữ
   lại để Postgres dùng index cho tiền tố. Bản cũ `contains`/`starts_with` (hạ `LOWER`) giữ nguyên.
   `search::contains_exact`/`search::starts_with` (nhận `ColumnTrait` của SeaORM) là đường cũ: module chuyển sang
   `db` thì dùng hai hàm mới; gỡ cùng cầu SeaORM.
4. `time::TimeZone::fixed(offset_seconds) -> Option<TimeZone>`: |lệch| < 24 giờ, không giờ mùa hè; `name()` trả
   `±HH:MM` (thêm `:SS` khi lệch lẻ giây). `TimeZone::get` không nhận tên đó — lưu độ lệch, không lưu tên.

Lý do: `customers`, `support`, `compliance`, `catalog`, `reporting` cần đúng các dạng này để chuyển sang lớp `db`
(bước 71 G1/G2). Kiểu kết quả theo dự phòng là cách duy nhất cho cả hai chỗ dùng (đọc không `Option` ở
`reporting`, ghi vào cột nullable ở `customers`) mà không thêm hàm đổi kiểu.

Đã cân nhắc: `Expr::eq(T)` nhận giá trị cộng thêm `eq_expr` (hai cách cho một việc); `Expr::nullable()` để đổi
kiểu trước khi so (dài hơn ở mọi chỗ gọi); `coalesce` luôn trả `T` (không ghi được vào cột nullable); thêm `excluded(col)` cho upsert (chưa module
nào cần); `PRAGMA case_sensitive_like` (toàn cục, đã deprecated) hay `GLOB` riêng SQLite (rẽ nhánh theo database
trong lúc dựng điều kiện); `INSTR`/`POSITION` (mỗi database một tên).
