//! Uỷ quyền theo cây khách hàng (bước 34 mục 10): khách cha cho người giữ một role của mình
//! vào khách con với role đó, ở một nút của khách con. Dòng thuộc khách CHA (`tenant_id`): cha cấp
//! và thu hồi cùng transaction với event của mình; khách con đọc qua database của cha.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0032_delegations"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("auth_delegation")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("child_tenant_id"))
                .column(schema::uuid("role_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("reason", 500))
                .column(schema::uuid_null("granted_by"))
                .column(schema::timestamp_with_time_zone_null("expires_at"))
                .column(schema::timestamp_with_time_zone_null("revoked_at"))
                .column(schema::uuid_null("revoked_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("auth_delegation_child_idx")
                .on("auth_delegation", ["tenant_id", "child_tenant_id", "revoked_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("auth_delegation");
    }
}
