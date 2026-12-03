//! Menu theo website (bước 34): `org_id` là nút (website) của menu; menu cũ thuộc nút gốc
//! (= ID của khách, website của cả khách). Khoá unique thêm `org_id`: mỗi website một menu `main`
//! riêng. Cột NULL được ở database, điền ngay ở đây và service luôn ghi.

use autoxide_kernel::migration::schema;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

const TABLE: &str = "menus_menus";
const UNIQUE: &str = "menus_menus_key_locale_unique";

fn unique(columns: &[&str]) -> Index {
    Index::unique(UNIQUE).on(TABLE, columns)
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("org_id")));
        plan.sql("UPDATE menus_menus SET org_id = tenant_id");
        plan.drop_index(UNIQUE, TABLE);
        plan.create_index(unique(&["tenant_id", "org_id", "key", "locale"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNIQUE, TABLE);
        plan.create_index(unique(&["tenant_id", "key", "locale"]));
        plan.alter_table(Alter::table(TABLE).drop_column("org_id"));
    }
}
