//! Migration của module `conversations`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm file
//! mới và một dòng vào cuối [`all`].

mod m0001_create_conversations;
mod m0007_voice;
mod m0008_notify_window;
mod m0009_list_indexes;
mod m0010_voice_line_zone;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_conversations::Migration),
        // Bảng phụ trợ của kernel: outbox event, job, throttle.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "conversations"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "conversations"),
        autoxide_kernel::job::jobs_migration("m0004_create_jobs", "conversations"),
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0005_create_throttle",
            "conversations",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_helpers",
            vec![
                autoxide_kernel::event::tenant_table("conversations"),
                autoxide_kernel::job::tenant_table("conversations"),
                autoxide_kernel::unstable::throttle::tenant_table("conversations"),
            ],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "conversations"),
        // Gọi điện trong chat: đường dây, yêu cầu gọi lại, cuộc gọi, event webhook.
        Box::new(m0007_voice::Migration),
        // Khung báo tin chưa đọc bắt đầu từ tin chưa đọc đầu tiên.
        Box::new(m0008_notify_window::Migration),
        // Index cho danh sách có phân trang (bước 70 P9).
        Box::new(m0009_list_indexes::Migration),
        // Giờ nhận gọi lại theo múi giờ của nút (`organizations.timezone`), bỏ độ lệch UTC riêng của đường dây.
        Box::new(m0010_voice_line_zone::Migration),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "conversations",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
    ]
}
