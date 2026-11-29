## D-20261129-fresh-read-pool · Đọc "luôn thấy dữ liệu mới" của kernel đi qua pool đọc khi không có bản sao đọc — 2026-11-29 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: chỗ kernel cần đọc dữ liệu vừa commit trong lúc chính nó đang mở transaction ghi (chép bảng khi tách / gộp
khách: `transfer::fresh`, `RelocationContext::source_snapshot`) đọc qua `Database::fresh_connection`:

- SQLite: pool đọc (cùng file, WAL).
- Postgres không có bản sao đọc (`DATABASE_READ_URL` trống): pool đọc. Pool này trỏ vào chính database chính, nên thấy
  mọi thay đổi đã commit mà không lấy kết nối của pool ghi.
- Postgres có bản sao đọc: pool ghi, vì bản sao có thể trễ. Tách / gộp khách không bao giờ chạy trên cùng một database
  (`tenancy.relocation_same_database`), nên transaction ở đích không giữ kết nối của pool ghi đó; không cần kiểm số kết
  nối ghi.

Snapshot của nguồn mở bằng `REPEATABLE READ READ ONLY` trên kết nối đó (Postgres), hay transaction đọc (SQLite).

Thay phần "Postgres trên kết nối ghi" của mục `RelocationContext::source_snapshot()` trong
D-20261129-relocate-table-handles. Mục đó giữ nguyên ở mọi phần khác.

Lý do: phiên điều phối kiểm #665 chỉ ra snapshot trên pool ghi có thể phải chờ transaction ghi đang giữ kết nối khi
pool ghi chỉ có một kết nối. Pool đọc không có bản sao đọc là cùng database chính nên không mất gì về độ mới của dữ liệu.

Đã cân nhắc:
- Giữ pool ghi và báo lỗi khi pool ghi chỉ có một kết nối: chặn nhầm cấu hình hợp lệ, vì nguồn và đích luôn là hai
  database khác nhau.
- Kết nối riêng ngoài hai pool cho mỗi lần đọc: thêm một kết nối tới database mỗi lần dời khách mà không được gì hơn
  pool đọc.
