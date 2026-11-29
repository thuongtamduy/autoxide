## D-20261128-recovery-objectives · RPO / RTO ghi theo từng cách triển khai trong DEPLOY.md; diễn tập khôi phục là test e2e trong gate, gồm khách có database và kho file riêng — 2026-11-28 — agent quyết

Chủ đề: Vận hành và hiệu năng

Quyết định: mục "Recovery objectives (RPO and RTO)" của `docs/DEPLOY.md` (EN + VI) là nơi duy nhất ghi RPO / RTO, mỗi
dòng một cách triển khai có trong hướng dẫn (một máy SQLite, Compose + PostgreSQL, PostgreSQL có khôi phục về một thời
điểm, nhiều máy chủ + máy dự phòng, placement, file trên S3), kèm điều chỉnh để tốt hơn. Không hứa con số tuyệt đối cho
RTO (phụ thuộc cỡ dữ liệu và hạ tầng của người cài) — ghi cỡ độ lớn và bảo người vận hành tự đo bằng diễn tập. Diễn
tập khôi phục là test e2e chạy trong gate ở mọi PR, cả hai database: database chính + file
(`restore_drill.rs`, có từ bước 39), placement trống lại (`multi_backup_all_roi_restore_placement`), và mới:
`restore_drill_tenants.rs` — khách ở database riêng **và** kho file riêng mất cả hai, `restore --placement` đưa về,
khách ở database chung không bị ảnh hưởng. Không thêm job CI.

Lý do: G13 (D-20261126-release-1-0-readiness) cần người vận hành biết mất bao nhiêu và chờ bao lâu theo đúng cách họ
triển khai; một con số chung cho mọi cách sẽ sai với hầu hết. Diễn tập đặt trong gate thì chạy ở mọi PR mà không tốn máy
CI riêng (CI miễn phí), và hỏng ngay khi một thay đổi làm restore sai.

Đã cân nhắc: job CI hằng đêm chạy binary thật với backup / restore qua dòng lệnh (trùng với test e2e đã gọi đúng hàm của
lệnh, thêm phút CI); ghi RPO / RTO ở một file riêng (thêm một chỗ phải giữ khớp với các mục backup của DEPLOY.md).
