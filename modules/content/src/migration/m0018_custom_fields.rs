//! Cột `custom_fields` của `content_entries` (bước 51 P19): giá trị trường tự định nghĩa của
//! khách, JSON trong `text` (như nhau trên SQLite và Postgres). Dòng có sẵn: `NULL` (không có giá trị).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0018_custom_fields"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_entries").add_column(schema::text_null("custom_fields")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_entries").drop_column("custom_fields"));
    }
}
