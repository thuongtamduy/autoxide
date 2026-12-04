//! Endpoint theo nhánh (mô hình mối đe doạ 04/12): nút tổ chức của endpoint, người chịu trách nhiệm và bản chụp
//! quyền của họ, lý do máy chủ tự tắt. Endpoint đã có giữ `org_id` NULL — endpoint của cả khách, như trước.
//! Index `(tenant_id, org_id, id)`: danh sách lọc theo nhánh của người quản lý, sắp theo `id`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

const TABLE: &str = "webhooks_endpoint";
const INDEX: &str = "webhooks_endpoint_org_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_endpoint_scope"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi cột một câu `ALTER`: SQLite chỉ thêm được một cột mỗi câu.
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("org_id")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("owner_id")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("owner_credential")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("owner_limit")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::string_null("paused_reason")));
        plan.create_index(Index::new(INDEX).on(TABLE, ["tenant_id", "org_id", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        for column in ["paused_reason", "owner_limit", "owner_credential", "owner_id", "org_id"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}
