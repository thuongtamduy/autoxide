//! Migration của module `shipping`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm file mới
//! và một dòng vào cuối [`all`].

mod m0001_create_shipping;
mod m0007_carrier_environment;
mod m0008_sweep_indexes;

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_shipping::Migration),
        // Bảng `shipping_events` (transactional outbox) và `shipping_jobs`, định nghĩa ở kernel.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "shipping"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "shipping"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_events",
            vec![autoxide_kernel::event::tenant_table("shipping")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "shipping"),
        // Job: đặt với hãng, xử lý webhook, ghi sổ cái COD, nhập bảng kê.
        autoxide_kernel::job::jobs_migration("m0005_create_jobs", "shipping"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0006_tenancy_jobs",
            vec![autoxide_kernel::job::tenant_table("shipping")],
        ),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "shipping",
            &[
                autoxide_kernel::migration::HelperTable::Events,
                autoxide_kernel::migration::HelperTable::Jobs,
            ],
        ),
        // `sandbox` (bool) của tài khoản hãng → `environment`, như mọi bộ nối nhà cung cấp.
        Box::new(m0007_carrier_environment::Migration),
        // Index cho câu quét mọi khách của lịch (vận đơn quá hạn hỏi hãng, webhook quá hạn giữ).
        Box::new(m0008_sweep_indexes::Migration),
        // Bảng `shipping_throttle`: giới hạn số lần ước tính công khai hỏi giá hãng (theo client, theo khách).
        autoxide_kernel::unstable::throttle::throttle_migration(
            "m0009_create_throttle",
            "shipping",
        ),
        autoxide_kernel::tenancy::migration::adopt(
            "m0010_tenancy_throttle",
            vec![autoxide_kernel::unstable::throttle::tenant_table("shipping")],
        ),
    ]
}

/// Tạo index `name` trên `table`.
pub(crate) fn index(plan: &mut Plan, table: &str, name: &str, columns: &[&str], unique: bool) {
    plan.create_index(
        (if unique { Index::unique(name) } else { Index::new(name) }).on(table, columns),
    );
}

/// Bảng có khoá chính `id` (UUIDv7 sinh trong ứng dụng) và `tenant_id`.
pub(crate) fn table(name: &str) -> Table {
    Table::new(name).column(schema::pk_uuid("id")).column(schema::uuid("tenant_id"))
}

/// Thêm các cột của một địa chỉ (`Address` của module `address`, cộng mã bưu chính cho địa chỉ
/// nước ngoài). Tên tỉnh / xã chụp lúc ghi: danh mục đổi sau không đổi địa chỉ đã lưu.
pub(crate) fn address_columns(
    table: autoxide_kernel::migration::Table,
) -> autoxide_kernel::migration::Table {
    table
        .column(schema::string_len("country", 2))
        .column(schema::string_len("province_code", 64))
        .column(schema::string_len("province_name", 200))
        .column(schema::string_len("commune_code", 64))
        .column(schema::string_len("commune_name", 200))
        .column(schema::string_len("line", 300))
        .column(schema::string_len_null("postal_code", 20))
}
