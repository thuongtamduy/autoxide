//! Form có thể thuộc một nút của cây tổ chức (bước 34): `org_id` NULL được — NULL là form
//! của cả khách (mọi form có sẵn); có giá trị là form của nút đó (cửa hàng, người bán).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Index, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("forms_forms").add_column(schema::uuid_null("org_id")));
        plan.create_index(
            Index::new("forms_forms_org_idx").on("forms_forms", ["tenant_id", "org_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("forms_forms_org_idx", "forms_forms");
        plan.alter_table(Alter::table("forms_forms").drop_column("org_id"));
    }
}
