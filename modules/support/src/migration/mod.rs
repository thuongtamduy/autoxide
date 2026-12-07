//! Migration của module `support`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm file mới
//! và một dòng vào cuối [`all`].

mod m0001_create_support;
mod m0008_create_teams;
mod m0009_policies;
mod m0010_macros;
mod m0011_drafts;
mod m0012_auto_replies;
mod m0013_list_indexes;
mod m0014_solved_index;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_support::Migration),
        // Bảng phụ trợ của kernel: outbox event, job, throttle, nonce chống spam.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "support"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "support"),
        autoxide_kernel::job::jobs_migration("m0004_create_jobs", "support"),
        autoxide_kernel::unstable::throttle::throttle_migration("m0005_create_throttle", "support"),
        autoxide_kernel::unstable::antispam::antispam_migration(
            "m0006_create_antispam_nonces",
            "support",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0007_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("support"),
                autoxide_kernel::job::tenant_table("support"),
                autoxide_kernel::unstable::throttle::tenant_table("support"),
                autoxide_kernel::unstable::antispam::tenant_table("support"),
            ],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "support"),
        // Nhóm nhân viên, thành viên, quy tắc tự phân công (mục 2).
        Box::new(m0008_create_teams::Migration),
        // Chính sách hỗ trợ theo nút, phút đã chờ người mua (mục 3).
        Box::new(m0009_policies::Migration),
        // Câu trả lời mẫu theo nút (mục 4).
        Box::new(m0010_macros::Migration),
        // Bản nháp trả lời của AI (mục 5).
        Box::new(m0011_drafts::Migration),
        // Nhật ký trả lời tự động (mục 6).
        Box::new(m0012_auto_replies::Migration),
        // Index của danh sách có phân trang (bước 70 P9 mục 3).
        Box::new(m0013_list_indexes::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "support",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // Index cho job tự đóng phiếu đi theo lô (`status`, con trỏ `id`).
        Box::new(m0014_solved_index::Migration),
    ]
}
