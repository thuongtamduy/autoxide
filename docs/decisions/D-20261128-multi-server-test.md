## D-20261128-multi-server-test · Test "nhiều máy chủ" là ba bản chạy trong một tiến trình test, mỗi bản pool và worker riêng, trong gate trên cả hai database — 2026-11-28 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: mục G13 "Chạy nhiều máy chủ cùng lúc" được kiểm bằng test tích hợp của kernel
`crates/kernel/tests/integration/multi_server.rs`: ba "máy chủ", mỗi cái `Database::connect` riêng (pool riêng), bộ
module riêng, worker và bộ phát event riêng, khởi động cùng lúc dưới `MigrationLock` như `serve`, rồi chạy song song
trên runtime nhiều thread. Test nằm trong gate (mọi PR chạy trên SQLite, CI chạy cả PostgreSQL), không thêm job CI mới.
Tài liệu sức chứa là `docs/CAPACITY.md` (EN + VI).

Lý do: thứ có thể giao trùng giữa các máy chủ đều đi qua database (claim job, lịch, `kernel_event_deliveries`, khoá
migration); pool riêng cho mỗi bản là đúng ranh giới đó, nên ba tiến trình thật không bắt thêm lỗi nào mà ba bản trong
một tiến trình bỏ sót, trong khi job CI dựng binary rồi chạy ba tiến trình tốn thêm một máy và vài phút build mỗi PR
(CI miễn phí, D-20261127-ci-runner-budget). Khởi động đồng thời của chương trình thật với mọi module đã có ở
`crates/app/src/e2e/startup.rs`.

Đã cân nhắc: job CI chạy ba `autoxide serve` thật trên PostgreSQL (thêm thời gian CI, khó quan sát "chạy đúng một lần"
từ ngoài tiến trình); chỉ dựa vào các test thành phần có sẵn (`job.rs`, `event_per_subscriber.rs`) — chúng dùng chung
một pool và một bộ module, không phủ việc khởi động đồng thời cùng việc nền đan xen.
