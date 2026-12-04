//! Lời mời người dùng qua email (bước 34 mục 12): quản trị viên mời kèm role định sẵn ở một
//! nút; người được mời chấp nhận bằng link dùng một lần. Role giữ dạng danh sách JSON trong dòng
//! lời mời (một bảng thay hai: không ai truy vấn theo từng role của lời mời).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0033_invitations"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_invitation")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("email", 254))
                .column(schema::string_len("name", 200))
                .column(schema::uuid("org_id"))
                // JSON: mảng ID role.
                .column(schema::text("role_ids"))
                .column(schema::string_len_null("reference", 200))
                .column(schema::uuid_null("invited_by"))
                .column(schema::string_len("status", 16))
                .column(schema::timestamp_with_time_zone("expires_at"))
                .column(schema::uuid_null("accepted_user_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        for (name, columns) in [
            ("auth_invitation_status_idx", ["tenant_id", "status", "created_at"]),
            ("auth_invitation_email_idx", ["tenant_id", "email", "id"]),
        ] {
            plan.create_index((Index::new(name)).on("auth_invitation", columns));
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_invitation");
    }
}
