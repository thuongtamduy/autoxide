//! Cột `custom_fields` của `content_published` (bước 51 P19): trường tự định nghĩa chép từ mục khi
//! đăng, JSON trong `text`. Bản công khai có sẵn: `NULL` (đăng lại thì có).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0020_published_custom_fields"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_published").add_column(schema::text_null("custom_fields")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_published").drop_column("custom_fields"));
    }
}
