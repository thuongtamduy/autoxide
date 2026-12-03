//! Item thuộc một nút của cây tổ chức (bước 34): cửa hàng, người bán trên sàn có thư viện
//! riêng. `org_id`: item cũ ở nút gốc (= ID của khách). Cột NULL được ở database, điền ngay ở đây
//! và service luôn ghi. Thư mục và nhãn giữ cấp khách.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("media_item").add_column(schema::uuid_null("org_id")));
        plan.sql("UPDATE media_item SET org_id = tenant_id");
        plan.create_index(
            Index::new("media_item_org_idx").on("media_item", ["tenant_id", "org_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("media_item_org_idx", "media_item");
        plan.alter_table(Alter::table("media_item").drop_column("org_id"));
    }
}
