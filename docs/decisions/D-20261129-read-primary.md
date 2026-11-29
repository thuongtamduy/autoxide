## D-20261129-read-primary · `TenantDb::read_primary()`: đọc trên kết nối ghi không mở transaction; handle đọc không bao giờ ghi — 2026-11-29 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: lớp `db` có `tenant.db().read_primary()`, handle chỉ đọc (cùng kiểu `TenantRead`) chạy trên kết nối ghi mà
không mở transaction, cho số ít câu đọc không được trễ khi `read()` đi bản sao đọc (`DATABASE_READ_URL`) — vd `webhooks`
nhận event phải thấy endpoint vừa tạo. Mọi handle đọc (kể cả cái này) từ chối câu ghi (`sql(…).execute()`) ngay ở kernel
với lỗi nội bộ nêu cách đúng (`begin_write()`), không chờ database chặn.

Lý do: chuyển `webhooks` sang lớp `db` (cụm 1) phải thay "đọc trên `database().write()`" bằng mở `begin_write()` rồi
rollback chỉ để đọc — trên Postgres thêm hai lượt khứ hồi mỗi event, trên SQLite chiếm khoá ghi (`BEGIN IMMEDIATE`). Đọc
không transaction trên kết nối ghi là đúng hành vi cũ. Trước đây handle đọc chỉ "không ghi được" vì kết nối đọc bị
database cấm ghi; handle trên kết nối ghi không có rào đó, nên kernel tự chặn — không có lối ghi ngoài transaction.

Đã cân nhắc: giữ `begin_write()` + rollback (đúng nhưng tốn khứ hồi và khoá ghi trên đường nóng); một kiểu handle riêng
cho đọc trên kết nối chính (thêm kiểu vào hợp đồng mà không thêm khả năng nào); chặn câu ghi bằng kiểu (tách
`Queries::sql` thành hai) — phá vỡ chữ ký đang dùng.
