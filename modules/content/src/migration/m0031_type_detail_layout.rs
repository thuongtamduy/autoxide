//! Trang chi tiết dựng sẵn của loại nội dung tự định nghĩa (bước 67): cột `detail_layout` của
//! `content_types` — bố cục khối (JSON trong `text`) mọi mục của loại có trang dùng chung, với khối
//! `content.entry_field` hiện một trường của mục đang xem. `NULL`: không có bố cục mẫu.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, Plan};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0031_type_detail_layout"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_types").add_column(schema::text_null("detail_layout")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("content_types").drop_column("detail_layout"));
    }
}
