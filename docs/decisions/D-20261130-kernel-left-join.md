## D-20261130-kernel-left-join · Lớp `db` có LEFT JOIN, cột của bảng nối và `with` — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `Find::left_join(A::X.eq_col(S::Y))` nối trái `S` vào câu; `A` là bản ghi gốc hay một bản ghi đã nối (kiểm
lúc chạy). Bộ lọc khách của `S` nằm trong `ON`, không trong `WHERE`: dòng gốc không có dòng nối vẫn ra (cột nối NULL),
dòng nối của khách khác không bao giờ khớp. Cột của bảng nối chọn bằng `S::COL.joined()` (đọc `T`, phải là `join`) hay
`S::COL.left_joined()` (đọc `Option<T>`; trait niêm phong `Nullable`); chọn cột của bảng chưa nối, hay `joined()` trên
bảng chỉ nối trái, là lỗi lúc chạy. `Find::with((…))` đọc cả dòng của bản ghi gốc kèm các cột thêm, thành `(R, (…))`.
Thêm `Col::ends_with_verbatim`, và ba phép tìm nguyên văn (`contains_` / `starts_with_` / `ends_with_verbatim`) nhận cả
cột `Option<String>` (trait niêm phong `Text`). Danh sách `select` dài tới 12 cột.

Lý do: đường nóng của mọi request đã đăng nhập (`auth`: người dùng kèm role và permission, kèm "phiên còn sống") phải
là MỘT câu (D-076, D-319) — người không có role nào vẫn phải ra một dòng, nên cần LEFT JOIN; dòng người dùng có hơn 12
cột nên cần đọc cả bản ghi kèm cột thêm. Bộ lọc SCIM (RFC 7644 `ew`) cần "kết thúc bằng" trên cột khoá đã chữ thường,
có cột cho phép NULL (`external_key`). Đặt bộ lọc khách trong `ON` là cách duy nhất giữ đúng nghĩa của LEFT JOIN mà vẫn
cách ly khách (đặt trong `WHERE` biến nó thành INNER JOIN).

Đã cân nhắc: hai câu (người dùng, rồi role) — đảo D-319, thêm một vòng mạng mỗi request trên Postgres; SQL viết tay
(`db.sql`) — mỗi chỗ cần lý do đo được và kiểm khách chỉ là rào phụ; kiểu `Option<T>` quyết định bằng kiểu của `Find`
(theo dõi join ở mức kiểu) — API nặng hơn hẳn cho cùng một phép kiểm mà lúc chạy đã bắt được.
