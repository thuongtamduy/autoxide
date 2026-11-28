## D-20261128-fault-tests · Thử hỏng là test tích hợp trong gate trên cả hai database; sự cố tạo bằng cơ chế thật của từng database, không thêm job CI — 2026-11-28 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: mục G14 "Thử hỏng có chủ đích" là `crates/kernel/tests/integration/faults.rs` (mất kết nối giữa
transaction, database khởi động lại / chuyển máy dự phòng, đầy ổ đĩa, tiến trình bị giết giữa job, giữa lúc giao event,
giữa lúc migrate) và `crates/app/src/e2e/faults.rs` (bị giết giữa `autoxide backup`: kiểm tất định rằng `backup.json` ghi sau cùng và thư mục thiếu nó bị restore từ chối, chỉ module lõi cho nhanh — bản đầu cắt theo đồng hồ mất ~3 phút trên PostgreSQL mà gần như không bao giờ thử nhánh "đã xong"), chạy trong gate ở mọi PR trên
SQLite và PostgreSQL. Cách tạo sự cố: PostgreSQL cắt kết nối thật bằng `pg_terminate_backend` (cắt mọi kết nối = khởi
động lại / failover theo góc nhìn của máy chủ); đầy đĩa trên PostgreSQL báo bằng trigger trả đúng mã `53100 disk_full`,
trên SQLite bằng `max_page_count` (lỗi `SQLITE_FULL` thật) — tài liệu ghi rõ phần PostgreSQL là mô phỏng; tiến trình bị giết là task bị huỷ rồi hạn giữ việc hết. Kết
quả ghi ở mục "Fault tests" của `docs/CAPACITY.md` (EN + VI). Cam kết là "xong đúng một lần, bắt đầu ít nhất một lần"
(D-054), không phải "chỉ bắt đầu một lần".

Lý do: cái cần chứng minh là hành vi của Autoxide khi database trả lỗi hay biến mất, và các cơ chế trên tạo đúng lỗi
máy chủ nhận được ngoài đời mà không cần quyền root trên máy CI hay khởi động lại service container (job CI riêng với
Docker / tmpfs / toxiproxy tốn thêm máy và phút trên CI miễn phí, D-20261127-ci-runner-budget). Đầy đĩa thật trên
PostgreSQL cần tablespace trên một thư mục nhỏ ở máy chủ database — service container của CI không cho làm.

Đã cân nhắc: job CI hằng đêm dùng toxiproxy và `docker restart` PostgreSQL (gần đời thật hơn với mạng chập chờn, nhưng
thêm hạ tầng phải bảo trì, và phần máy chủ tự nối lại đã được phủ bằng cắt kết nối thật); làm đầy đĩa thật bằng tmpfs
(cần quyền mount trên runner, khác nhau giữa máy dev và CI).
