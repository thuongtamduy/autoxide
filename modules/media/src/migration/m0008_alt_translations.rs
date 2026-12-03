//! Bảng `media_alt_translations`: `alt` theo ngôn ngữ. Khoá chính (`media_id`, `locale`);
//! không foreign key (như mọi bảng của module) — xoá hẳn item thì service xoá bản dịch cùng
//! transaction. Chưa có `tenant_id`: bảng `media_item` chưa theo khách (bước 33 thêm cho cả hai).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_alt_translations"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("media_alt_translations")
                .column(schema::uuid("media_id"))
                .column(schema::string_len("locale", 35))
                .column(schema::text("alt"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["media_id", "locale"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("media_alt_translations");
    }
}
