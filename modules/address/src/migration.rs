//! Migration của module `address`, theo thứ tự áp dụng. Đã commit thì không sửa — thêm migration
//! mới vào cuối [`all`].
//!
//! `address_dataset`, `address_unit` là bảng **mặt điều khiển**: danh mục hành chính dùng
//! chung mọi khách, không có `tenant_id`, chỉ có dữ liệu ở database điều khiển.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) fn all() -> Vec<Box<dyn MigrationTrait>> {
    vec![
        Box::new(CreateAddress),
        // Bảng `address_events` (transactional outbox): event `address.dataset_imported`.
        autoxide_kernel::event::outbox_migration("m0002_create_events", "address"),
        autoxide_kernel::event::outbox_actor_migration("m0003_add_event_actor", "address"),
        autoxide_kernel::tenancy::migration::adopt(
            "m0004_tenancy_helpers",
            vec![autoxide_kernel::event::tenant_table("address")],
        ),
        autoxide_kernel::event::outbox_access_migration("k0001_event_access", "address"),
        Box::new(ListIndexes),
        // `traceparent` của bảng job / event: lần chạy job, lượt giao event nối vào trace của request.
        autoxide_kernel::telemetry::trace_context_migration(
            "k0002_trace_context",
            "address",
            &[autoxide_kernel::migration::HelperTable::Events],
        ),
    ]
}

struct CreateAddress;

impl autoxide_kernel::migration::Migration for CreateAddress {
    fn name(&self) -> &'static str {
        "m0001_create_address"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("address_dataset")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("country", 2))
                .column(schema::string_len("effective_from", 10))
                .column(schema::string_len("title", 300))
                .column(schema::text("source_url"))
                .column(schema::string_len("retrieved_on", 10))
                .column(schema::string_len("sha256", 64).unique_key())
                .column(schema::integer("province_count"))
                .column(schema::integer("commune_count"))
                .column(schema::timestamp_with_time_zone("imported_at")),
        );
        plan.create_table(
            Table::new("address_unit")
                .column(schema::pk_uuid("id"))
                .column(schema::string_len("country", 2))
                .column(schema::integer("level"))
                .column(schema::string_len("code", 10))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("name_folded", 200))
                .column(schema::string_len("kind", 16))
                .column(schema::string_len_null("parent_code", 10))
                .column(schema::string_len("valid_from", 10))
                .column(schema::string_len_null("valid_to", 10))
                .column(schema::uuid("dataset_id")),
        );
        let indexes: [(&str, &[&str], bool); 3] = [
            ("address_unit_code_unique", &["country", "code", "valid_from"], true),
            ("address_unit_parent_idx", &["country", "level", "parent_code", "valid_to"], false),
            ("address_unit_name_idx", &["country", "name_folded"], false),
        ];
        for (name, columns, unique) in indexes {
            plan.create_index(
                (if unique { Index::unique(name) } else { Index::new(name) })
                    .on("address_unit", columns),
            );
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("address_unit");
        plan.drop_table("address_dataset");
    }
}

/// Index cho danh sách tỉnh / xã có phân trang (bước 70 P9 mục 3): cột lọc + cột sắp
/// (`code`) + id, để database nhảy thẳng tới điểm bắt đầu trang. Không index cũ nào là tiền tố của hai index
/// này (`address_unit_parent_idx` kết thúc bằng `valid_to`), nên không xoá index nào.
struct ListIndexes;

/// `(tên index, cột)` thêm mới trên `address_unit`.
const LIST_INDEXES: [(&str, &[&str]); 2] = [
    ("address_unit_page_idx", &["country", "level", "code", "id"]),
    ("address_unit_parent_page_idx", &["country", "level", "parent_code", "code", "id"]),
];

impl autoxide_kernel::migration::Migration for ListIndexes {
    fn name(&self) -> &'static str {
        "m0005_list_indexes"
    }

    fn up(&self, plan: &mut Plan) {
        for (name, columns) in LIST_INDEXES {
            plan.create_index((Index::new(name)).on("address_unit", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        for (name, _) in LIST_INDEXES {
            plan.drop_index(name, "address_unit");
        }
    }
}
