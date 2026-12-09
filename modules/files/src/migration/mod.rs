//! Migration của module `files`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm
//! file mới và một dòng vào cuối [`all`].

mod m0001_create_file;
mod m0008_create_upload_sessions;

use autoxide_kernel::migration::Migration;
use autoxide_kernel::tenancy::migration::TenantTable;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_file::Migration),
        // Bảng `files_events` (transactional outbox), định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "files"),
        // Cột `actor_kind` của bảng `files_events` (người lạ khác hệ thống).
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "files"),
        // Bảng `files_jobs` (job queue): job dọn nội dung mồ côi hằng ngày.
        autoxide_kernel::job::jobs_migration("m0004_create_jobs", "files"),
        // Bảng phụ trợ của kernel (event, job, throttle, token, nonce) mang `tenant_id`.
        autoxide_kernel::tenancy::migration::adopt(
            "m0005_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("files"),
                autoxide_kernel::job::tenant_table("files"),
            ],
        ),
        // File thuộc một khách (bước 33).
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy",
            vec![
                TenantTable::new("files_file")
                    .index("files_file_owner_idx", ["tenant_id", "owner_id", "id"]),
            ],
        ),
        // Đường người làm vào khách (bước 34).
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "files"),
        // Bảng `files_uploads`: lượt tải thẳng lên S3 (bước 40 P4).
        autoxide_kernel::unstable::upload::uploads_migration("m0007_create_uploads", "files"),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "files",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Bảng của upload chia phần nối lại được (upload session).
        Box::new(m0008_create_upload_sessions::Migration),
    ]
}
