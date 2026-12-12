//! Hồ sơ theo luật của bên kiểm soát: sổ hoạt động xử lý, hồ sơ đánh giá tác động xử lý và hồ sơ đánh giá tác động
//! chuyển dữ liệu ra nước ngoài (`privacy_dossier`).
//!
//! Mỗi dòng là MỘT PHIÊN BẢN của một hồ sơ; các phiên bản của cùng hồ sơ chung `series_id` (ID của bản 1). Bản đã lập
//! (`final`) hay đã nộp (`submitted`) không sửa nội dung: cập nhật là lập bản mới (`version + 1`), bản cũ ghi
//! `superseded_by` — giữ được bản đã nộp cho cơ quan đúng như lúc nộp.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "privacy_dossier";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0003_dossiers"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("tenant_id"))
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("series_id"))
                .column(schema::integer("version"))
                .column(schema::string_len("kind", 30))
                .column(schema::string_len("title", 200))
                .column(schema::string_len("status", 20))
                // JSON: khoá trường (theo `rules/vn.json`) → chuỗi hay danh sách chuỗi.
                .column(schema::text("content"))
                .column(schema::string_len("rule_version", 10))
                .column(schema::uuid_null("superseded_by"))
                .column(schema::timestamp_with_time_zone_null("finalized_at"))
                .column(schema::timestamp_with_time_zone_null("submitted_at"))
                .column(schema::string_len_null("submission_reference", 200))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Danh sách lọc theo loại / trạng thái / hồ sơ, phân trang theo ID.
        plan.create_index(
            Index::new("privacy_dossier_kind_idx").on(TABLE, ["tenant_id", "kind", "id"]),
        );
        plan.create_index(
            Index::new("privacy_dossier_status_idx").on(TABLE, ["tenant_id", "status", "id"]),
        );
        plan.create_index(Index::new("privacy_dossier_list_idx").on(TABLE, ["tenant_id", "id"]));
        plan.create_index(
            Index::new("privacy_dossier_series_idx").on(TABLE, ["tenant_id", "series_id", "id"]),
        );
        // Mọi phiên bản của một hồ sơ; một phiên bản duy nhất cho mỗi số (hai người lập bản mới cùng lúc: một bên thua).
        plan.create_index(
            Index::unique("privacy_dossier_series_unique")
                .on(TABLE, ["tenant_id", "series_id", "version"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table(TABLE);
    }
}
