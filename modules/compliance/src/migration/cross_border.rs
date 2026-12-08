//! `m0029_cross_border` (G22 mục 5): sổ bên xử lý dữ liệu nhận dữ liệu cá nhân của khách, khai báo của khách cho
//! từng bên, và lần khách ghi đã nộp hồ sơ đánh giá tác động chuyển dữ liệu ra nước ngoài (Luật 91/2025/QH15 Điều 20,
//! NĐ 356/2025/NĐ-CP Điều 18, 20).
//!
//! - `compliance_processors`: bản chụp hằng ngày từ `DataProcessors` của mọi module; `first_seen_at` là lần đầu thấy
//!   (mốc hạn khi khách không khai lần chuyển đầu), `baseline` khi module khai bên đó chưa từng có trong lần chụp
//!   nào của khách (lần chụp đầu của khách, hay module mới khai sau nâng cấp: lần chuyển thật có thể sớm hơn nhiều),
//!   `abroad_since` lần đầu thấy bên đó ra nước ngoài, `removed_at` khi bên đó thôi nhận dữ liệu.
//! - `compliance_processor_sources`: module nào đã khai bên xử lý (kể cả khai rỗng) ở lần chụp nào của khách.
//! - `compliance_processor_declarations`: khách khai nước, ngoại lệ của luật, lần chuyển đầu; kèm tên và nước module
//!   khai lúc đó — bên đổi thì khai báo hết hiệu lực.
//! - `compliance_transfer_filings`: chỉ thêm; mỗi lần nộp (lần đầu hay cập nhật) một dòng.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(super) struct CrossBorder;

const PROCESSORS: &str = "compliance_processors";
const DECLARATIONS: &str = "compliance_processor_declarations";
const SOURCES: &str = "compliance_processor_sources";
const FILINGS: &str = "compliance_transfer_filings";

impl autoxide_kernel::migration::Migration for CrossBorder {
    fn name(&self) -> &'static str {
        "m0029_cross_border"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(PROCESSORS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 100))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("service", 16))
                .column(schema::text("data"))
                .column(schema::text("subjects"))
                .column(schema::string_len_null("country", 2))
                .column(schema::timestamp_with_time_zone("first_seen_at"))
                .column(schema::timestamp_with_time_zone("changed_at"))
                .column(schema::timestamp_with_time_zone("last_seen_at"))
                .column(schema::timestamp_with_time_zone_null("removed_at"))
                .column(schema::boolean("baseline").default(false))
                .column(schema::timestamp_with_time_zone_null("abroad_since"))
                // Khoá của bên mới (cùng module, tên, nước) kế thừa dòng đã thôi này.
                .column(schema::string_len_null("replaced_by", 100)),
        );
        plan.create_table(
            Table::new(SOURCES)
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("module", 64))
                .column(schema::timestamp_with_time_zone("first_seen_at"))
                .primary_key(["tenant_id", "module"]),
        );
        super::index(plan, PROCESSORS, "compliance_processors_key", &["tenant_id", "key"], true);
        plan.create_table(
            Table::new(DECLARATIONS)
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 100))
                .column(schema::string_len("processor_name", 200))
                .column(schema::string_len_null("module_country", 2))
                .column(schema::string_len_null("country", 2))
                .column(schema::string_len_null("exemption", 64))
                .column(schema::timestamp_with_time_zone_null("first_transfer_at"))
                .column(schema::text_null("note"))
                .column(schema::uuid_null("updated_by"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "key"]),
        );
        plan.create_table(
            Table::new(FILINGS)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("kind", 16))
                .column(schema::timestamp_with_time_zone("submitted_at"))
                .column(schema::string_len_null("reference", 200))
                .column(schema::text("processor_keys"))
                .column(schema::text_null("note"))
                .column(schema::uuid_null("recorded_by"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Trang hồ sơ theo thứ tự ghi (`id` UUIDv7), lọc theo khách.
        super::index(
            plan,
            FILINGS,
            "compliance_transfer_filings_page_idx",
            &["tenant_id", "id"],
            false,
        );
    }

    fn down(&self, plan: &mut Plan) {
        super::drop_all(plan, &[FILINGS, DECLARATIONS, SOURCES, PROCESSORS]);
    }
}
