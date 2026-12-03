//! Bộ nháp chiến dịch từ một chương trình khuyến mại (bước 67): mỗi
//! yêu cầu là một dòng — chương trình, website, các kênh (trang đích, banner, chiến dịch `newsletter`),
//! ai yêu cầu (ảnh chụp quyền), kết quả của từng kênh. Chạy bằng job: gọi mô hình ngoài transaction.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0033_campaign_drafts"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_campaign_drafts")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Website (nút) của trang đích và banner; `NULL`: nút của người yêu cầu.
                .column(schema::uuid_null("org_id"))
                // Chỉ giữ ID của chương trình (không foreign key xuyên module).
                .column(schema::uuid("promotion_id"))
                .column(schema::string_len("locale", 16))
                // JSON: các kênh `page`, `banner`, `newsletter`.
                .column(schema::text("channels"))
                .column(schema::text("instruction"))
                .column(schema::string_len_null("banner_placement", 64))
                .column(schema::uuid_null("newsletter_list_id"))
                // `queued`, `succeeded`, `partial`, `failed`.
                .column(schema::string_len("status", 10))
                .column(schema::integer("tries"))
                .column(schema::string_len_null("error_code", 64))
                // JSON: kết quả của từng kênh (bản nháp tạo ra, hay mã lỗi).
                .column(schema::text_null("results"))
                // Người yêu cầu (ảnh chụp quyền), để job tạo nháp với đúng quyền đó.
                .column(schema::text("principal"))
                .column(schema::uuid("requested_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        plan.create_index(
            Index::new("content_campaign_drafts_requester_idx")
                .on("content_campaign_drafts", ["tenant_id", "requested_by", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_campaign_drafts");
    }
}
