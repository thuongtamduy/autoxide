## D-20261130-upgrade-matrix · Compose / Kubernetes nâng bằng `autoxide upgrade`; ma trận test nâng cấp của CI — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: phần (e) của D-20261126-upgrade-rollback và mục "ma trận test nâng cấp" của G3.

1. **Compose**: service `migrate` (`migrate up --all`) thành `upgrade` (`autoxide upgrade`), `app` chờ nó
   `service_completed_successfully`. Bản sao lưu trước khi nâng vào volume có tên `backups` gắn ở
   `/var/lib/autoxide/backups` (đường mặc định `backups/upgrade-…` của lệnh, theo `WORKDIR`); Dockerfile tạo sẵn thư mục
   đó thuộc user 10001 để volume mới ghi được. `compose.quickstart.yml` cũng có service `upgrade` và bỏ
   `AUTOXIDE_MIGRATE_ON_START`; hai service dùng chung image qua `x-image`.
2. **Kubernetes**: `Job` `autoxide-upgrade-<version>` chạy `upgrade --backup recent --backup-max-age-hours 30`. Pod
   không giữ gì trên đĩa nên bản sao lưu trong container sẽ mất; bản định kỳ (S3, mặc định 24 giờ) là đường lui, 30 giờ
   chừa chỗ cho một lượt định kỳ chạy chậm. Bị từ chối thì chờ lượt sau hay tự sao lưu rồi chạy `--no-backup`.
3. **Ma trận CI** (job `upgrade` của `ci.yml`): `from: [previous, oldest]` × `database: [sqlite, postgres]`.
   `cargo xtask upgrade-test --from previous|oldest|vX.Y.Z`; `oldest` đọc `OLDEST_UPGRADE_FROM` của
   `crates/app/src/compatibility.rs` (một nguồn). Kịch bản chính (nâng bằng `upgrade`, đọc lại, lùi bằng `rollback
   --to`, bản cũ chạy lại) chạy ở mọi ô. Hai kịch bản chỉ hứa cho một bước nâng chạy khi image là bản ngay trước
   (`TEST_UPGRADE_PREVIOUS=true`): bản cũ đang chạy trong lúc `upgrade` nâng rồi hai bản cùng phục vụ, mỗi bên đọc thứ bên
   kia ghi; chế độ nhiều khách có placement riêng (`upgrade` nâng và sao lưu placement, `rollback --to` lùi, bản cũ chạy
   lại và còn thấy khách).

Lý do: một lệnh nâng cấp chỉ có giá trị khi chính cách triển khai mẫu dùng nó. Chạy song song chỉ được hứa giữa hai bản
liền nhau (migration mở rộng — gate `migration-safety` chỉ xét migration chưa phát hành), nên không đòi nó từ 0.14.

Đã cân nhắc:

- `--backup-dir` trong volume `data`: lẫn bản sao lưu với dữ liệu đang chạy, và `restore` cần thư mục trống ở chỗ khác.
- Kubernetes dùng `emptyDir` hay PVC cho bản sao lưu: `emptyDir` mất khi pod xong; PVC thêm một tài nguyên mà người
  dùng S3 không cần.
- Chạy kịch bản song song từ bản cũ nhất: bản giữa có thể có bước thu hẹp; hứa sai điều không giữ được.
