## D-20261130-adopt-down-no-tenant · `down` của `tenancy::migration::adopt` giữ dòng `NO_TENANT`, bỏ bản trùng khoá — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `down` của helper `autoxide_kernel::tenancy::migration::adopt` (bỏ cột `tenant_id` khi lùi về bản trước khi có
đa khách, bước 33) đổi hai điểm; `up` không đổi, nên migration đã phát hành dùng helper này không đổi gì khi nâng.

1. **Dòng `NO_TENANT`** (UUID nil — việc của cả database, vd job theo lịch) không tính là "dòng của khách khác": không
   từ chối, giữ lại khi bỏ cột. Vẫn từ chối khi còn dòng của một khách thật khác khách mặc định.
2. **Bản `NO_TENANT` trùng một khoá duy nhất** (unique index hay khoá chính, không tính `tenant_id`) với dòng của khách
   mặc định bị **xoá** trước khi dựng lại bảng: bản trước đa khách chỉ giữ được một, và hai bản là cùng một việc (vd job
   theo lịch cùng khung giờ: bản cũ ghi cho khách mặc định, bản mới ghi cho cả database). Bản của khách được giữ.
   - Bảng mà bảng khác trong cùng lượt `adopt` trỏ khoá ngoại vào thì **không xoá** (xoá có thể kéo theo dòng của khách
     qua `ON DELETE CASCADE`): từ chối, nêu số dòng, để người vận hành tự xử lý. Bảng ngoài lượt trỏ vào thì helper vốn
     đã từ chối (`refuse_outside_references`), kiểm TRƯỚC khi xoá.
   - Bước đo của `autoxide rollback --dry-run` đếm các dòng này như dữ liệu mất (cần `--accept-data-loss`).
3. **Giới hạn ghi rõ**: `describe` không đọc điều kiện của unique index một phần (`WHERE`) hay cột biểu thức (Postgres);
   khoá như vậy được coi như index thường trên các cột của nó. Helper không tạo loại index đó.

Lý do: ma trận nâng cấp của CI (job `upgrade`, PR #689) chạy `rollback --to 0.14.0` (bản cũ nhất còn hỗ trợ, trước đa khách)
và hỏng hai lần: dòng job theo lịch `NO_TENANT` bị coi là của khách khác; giữ chúng thì trùng `unique_key` với bản của
khách mặc định. Lùi về bản trước phải chạy được mà không bắt người vận hành xoá tay hàng đợi job.

Đã cân nhắc:

- Xoá mọi dòng `NO_TENANT` khi lùi: mất việc của cả database mà bản cũ vẫn chạy được (job theo lịch đang chờ).
- Chỉ khử trùng ở bảng job của kernel (`<module>_jobs`): đúng ca đã gặp, nhưng bảng phụ khác của kernel (event, token)
  cũng mang `NO_TENANT`; luật theo khoá áp chung, và từ chối khi có tham chiếu giữ an toàn.
- Gán dòng `NO_TENANT` cho khách mặc định khi lùi (không xoá): vẫn trùng khoá với bản của khách.
