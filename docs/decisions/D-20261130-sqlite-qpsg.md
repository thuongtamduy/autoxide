## D-20261130-sqlite-qpsg · SQLite đi kèm build với QPSG để không biên dịch lại câu SQL ở mỗi lần chạy — 2026-11-30 — agent quyết

Chủ đề: Vận hành và hiệu năng

Quyết định: SQLite đóng gói kèm (`libsqlite3-sys` 0.40, feature `bundled`) build với `SQLITE_ENABLE_QPSG` qua
`[env] LIBSQLITE3_FLAGS = "-DSQLITE_ENABLE_QPSG"` ở `.cargo/config.toml` của repo và của `examples/external-module`
(nên cả workspace do `cargo xtask new-module --external` sinh). `Dockerfile` chép file đó trước lớp thư viện;
`autoxide doctor` (bước `database_version`) cảnh báo binary SQLite thiếu cờ, kèm cách sửa; test
`statement_reuse` của kernel giữ kết quả đúng khi chạy lại cùng câu với tham số khác và chặn build thiếu cờ.
Không vá sqlx.

Lý do: đọc mã SQLite 3.54.1 (`sqlite3.c` của `libsqlite3-sys` 0.40): khi QPSG tắt, bộ lập kế hoạch đọc giá trị
đang bind của tham số và đánh dấu câu "biên dịch lại khi bind" — `LIMIT ?` (`sqlite3ExprIsInteger` →
`sqlite3VdbeReprepareOnBind`, mọi lần bind), `cột = ?` (ước lượng tỉ lệ theo giá trị, và STAT4 mà `libsqlite3-sys`
bật sẵn, khi `PRAGMA optimize` đã lập `sqlite_stat4` — D-20261118-step39-sqlite-optimize); thêm vào đó sqlx 0.9.1 gọi
`sqlite3_clear_bindings` trước mỗi lần chạy, mà hàm này đánh dấu hết hạn mọi câu có cờ đó. Kết quả: gần như mọi câu
trên đường nóng bị biên dịch lại ở mỗi lần chạy. QPSG tắt toàn bộ cơ chế này ở gốc (các nhánh trên đều kiểm
`SQLITE_EnableQPSG` trước), nên chữa cả `LIMIT ?` — điều vá riêng `clear_bindings` không chữa được. Kết quả truy
vấn không đổi; chỉ mất khả năng chọn kế hoạch theo từng giá trị tham số (dữ liệu lệch nặng), giống kế hoạch chung
của câu đã chuẩn bị trên PostgreSQL. Số đo (30/11/2026, máy cloud 4 CPU dùng chung, binary release trước / sau
build xen kẽ hai lượt, `autoxide serve` thật, `oha` 16 kết nối 8 giây, SQLite file WAL, CPU của tiến trình máy chủ
chia số request): `GET /auth/me` 1,79 → 0,99 ms CPU (1 786 → 3 156 req/s), `GET /auth/users?limit=50` 3,95 → 2,86 ms,
`GET /audit?limit=20` 2,26 → 1,32 ms. Bản thử bỏ `clear_bindings` (#680) chỉ đạt 2,24 → 1,17 ms ở `auth/me`.

Đã cân nhắc: vá sqlx bằng `[patch]` (bỏ `clear_bindings`) — chỉ chữa phần `cột = ?`, không chữa `LIMIT ?` và STAT4,
và giữ một bản sqlx tự vá phải theo mỗi lần nâng; bật QPSG lúc chạy bằng `sqlite3_db_config(SQLITE_DBCONFIG_ENABLE_QPSG)`
cho từng kết nối — chữa cho cả binary build ngoài repo, nhưng sqlx/SeaORM không có API an toàn cho việc này, gọi FFI
cần `unsafe` (cấm). Cờ build là cách sqlx/`libsqlite3-sys` hỗ trợ chính thức; điểm yếu (binary build ngoài repo có
thể thiếu cờ) được bù bằng tài liệu (`docs/DEPLOY.md`, hướng dẫn module ở repo riêng), file mẫu trong ví dụ và cảnh
báo của `doctor`. Báo lên sqlx việc `clear_bindings` trước mỗi lần chạy làm SQLite bỏ câu đã biên dịch: đề xuất,
không chặn việc này.
