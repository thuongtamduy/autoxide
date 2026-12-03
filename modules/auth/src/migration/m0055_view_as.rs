//! "Xem như người dùng", chỉ đọc (bước 54 P13):
//!
//! - `auth_view_as_sessions`: phiên xem — người xem (`actor_id`, có thể là nhân sự nền tảng: `actor_tenant_id`),
//!   người bị xem, lần cấp hỗ trợ mở nó, hạn, lúc kết thúc và ai kết thúc. Mỗi request của token "xem như" đọc một
//!   dòng theo khoá chính.
//! - `auth_view_as_consents`: mã 6 chữ số người mua cấp phép ("Cho phép hỗ trợ xem tài khoản"), lưu băm, một mã còn
//!   sống mỗi người mua (unique), dùng một lần, đếm lần nhập sai.

use autoxide_kernel::migration::{Index, Plan, Table, schema};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0055_view_as"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_view_as_sessions")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("actor_id"))
                .column(schema::uuid("actor_tenant_id"))
                .column(schema::uuid("actor_session_id"))
                .column(schema::uuid("target_id"))
                .column(schema::string_len("target_realm", 16))
                .column(schema::uuid_null("support_grant_id"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("ended_at"))
                .column(schema::string_len_null("ended_by", 16))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        // Người mua rút phép: kết thúc phiên đang mở trên tài khoản đó.
        plan.create_index(
            Index::new("auth_view_as_sessions_target_idx")
                .on("auth_view_as_sessions", ["tenant_id", "target_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_view_as_sessions_sweep_idx")
                .on("auth_view_as_sessions", ["expires_at"]),
        );
        plan.create_table(
            Table::new("auth_view_as_consents")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::string_len("code_hash", 64))
                .column(schema::integer("failures"))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::timestamp_with_time_zone_null("used_at"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("auth_view_as_consents_user_unique")
                .on("auth_view_as_consents", ["tenant_id", "user_id"]),
        );
        plan.create_index(
            Index::new("auth_view_as_consents_sweep_idx")
                .on("auth_view_as_consents", ["expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_view_as_consents");
        plan.drop_table("auth_view_as_sessions");
    }
}
