//! `auth_deleted_account`: that an account was deleted, by its id alone. The only proof the nightly sweep of the data of people whose
//! account is gone acts on: an account that is merely not found (its tenant was erased, a backup was restored) proves nothing.
//! `auth_merge_received`: the merged tenants whose rows the tenant holds, and when they came, kept with the rows: a main database restored from an
//! older backup does not know of those merges.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_deleted_accounts"
    }

    // Không khoá ngoại: tài khoản đã mất. Không điền từ `auth_events`: event cũ không cho biết tài khoản là nhân sự hay người dùng cuối, và
    // không biết khách đã nhận dữ liệu của khách khác từ đó chưa. Đọc theo khách và `user_id` thì đúng khoá chính; tìm dấu của một người ở mọi khách
    // thì cần index theo `user_id`.
    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_deleted_account")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("user_id"))
                .column(schema::boolean("staff"))
                .column(schema::boolean("last_account"))
                .column(schema::timestamp_with_time_zone_null("account_deleted_at"))
                .column(schema::timestamp_with_time_zone_null("erasure_requested_at"))
                .primary_key(["tenant_id", "user_id"]),
        );
        plan.create_index(
            Index::new("auth_deleted_account_user_sweep_idx")
                .on("auth_deleted_account", ["user_id"]),
        );
        plan.create_table(
            Table::new("auth_merge_received")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("merged_tenant_id"))
                .column(schema::timestamp_with_time_zone("received_at"))
                .primary_key(["tenant_id", "merged_tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_merge_received");
        plan.drop_table("auth_deleted_account");
    }
}
