## D-20261130-migration-schema-files · Test `migration-schema`: chụp schema sau từng migration bằng `down` từng bước, file dạng thay đổi theo bước, sinh lại bằng `cargo xtask migration-schema` — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: dựng cơ chế mà D-20261126-migration-rewrite-proof mô tả (chưa có trong kho), với các chi tiết sau.

1. Test `e2e::migration_schema` của crate `autoxide` (có đủ module; kernel là module `kernel`), chạy trên database của
   `TEST_DATABASE_URL` như mọi test, nên CI chạy nó trên SQLite và Postgres. Trạng thái "sau từng migration" lấy bằng
   `up` mọi module rồi `down` từng bước một của từng module, chụp trước mỗi bước (rẻ hơn dựng lại database cho từng
   tiền tố migration, cùng kết quả); sau đó `up` lại và khẳng định bảng của module — rồi cả schema — giống lần `up` đầu.
2. Chuẩn hoá (testkit `schema_snapshot_where`): bảng `<module>_…` trừ bảng lịch sử `<module>_migrations`; cột theo thứ
   tự, kiểu (Postgres qua `format_type`, giữ độ dài), NULL, mặc định; index sắp xếp, tên do database đặt
   (`sqlite_autoindex_…`, `<bảng>_pkey`, `<bảng>_…_key`) thay bằng `(auto)`; khoá ngoại trên cả hai database; `CHECK` chỉ
   trên Postgres (SQLite chỉ giữ `CHECK` trong câu `CREATE TABLE`, đọc câu đó là trói vào renderer — điều mục gốc tránh).
3. File `xtask/migration-schema/<module>.<sqlite|postgres>.txt`: các bước theo thứ tự migration, mỗi bước in bảng mới
   (`+`), bảng đổi (`~`, in lại cả bảng) hay bảng bỏ (`-`), hoặc "(no schema change)" (bước dữ liệu). Lệch thì test ghi
   `….txt.new` cạnh file (như `check_openapi_snapshot`, testkit `check_text_snapshot`) và đỏ; file của module không còn
   cũng đỏ. `cargo xtask migration-schema [--postgres <url>]` chạy test rồi thay file; không nằm trong `cargo xtask regen`
   vì cần Postgres. Mốc đầu sinh từ `main` f9b72a44 (trước các PR viết lại migration của `auth`).

Lý do: PR viết lại migration cần bằng chứng lâu dài trên cả hai database mà không trói vào đầu ra của sea-query; file
theo bước cho người duyệt thấy đúng migration nào đổi gì, và giữ cả trạng thái giữa chừng (mục gốc yêu cầu).

Đã cân nhắc: chụp trạng thái cuối thôi (không bắt được viết lại làm lệch một bước giữa mà bước sau che đi); in đủ mọi
bảng ở mỗi bước (file gấp nhiều lần); biến môi trường để ghi đè file (luật `env-access` cấm crate app đọc biến môi
trường; cách `.new` đã có tiền lệ); đọc `CHECK` của SQLite từ `sqlite_master.sql`.
