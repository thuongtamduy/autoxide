//! Nhóm nút ngoài cây cho báo cáo (bước 38): tập nút tự do trong một khách ("cửa hàng miền
//! Bắc"), một nút ở nhiều nhóm được. Nhóm KHÔNG cấp quyền. Thành viên chỉ giữ ID nút (không foreign
//! key sang bảng nút: xoá / lưu trữ nút không xoá thành viên, báo cáo lịch sử vẫn gom được).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_groups"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("organizations_group")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("name_folded", 200))
                .column(schema::string_len_null("description", 1000))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_index(
            Index::unique("organizations_group_name_unique")
                .on("organizations_group", ["tenant_id", "name_folded"]),
        );
        plan.create_table(
            Table::new("organizations_group_member")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("group_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("added_by"))
                .column(schema::timestamp_with_time_zone("added_at"))
                .primary_key(["tenant_id", "group_id", "org_id"]),
        );
        plan.create_index(
            Index::new("organizations_group_member_org_idx")
                .on("organizations_group_member", ["tenant_id", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("organizations_group_member");
        plan.drop_table("organizations_group");
    }
}
