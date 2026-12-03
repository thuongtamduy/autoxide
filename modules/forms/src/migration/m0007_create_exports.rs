//! Bảng `forms_exports`: bản xuất CSV chạy bằng job (đặc tả 32 B3). Không foreign key, như mọi
//! bảng của module; file nằm ở nơi lưu chung (`dyn Storage`), khoá `forms/exports/<id>.csv`.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Index, Plan, Table};

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_create_exports"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("forms_exports")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("form_id"))
                .column(schema::uuid_null("requested_by"))
                .column(schema::string_len_null("status_filter", 16))
                .column(schema::string_len("state", 16))
                .column(schema::big_integer_null("row_count"))
                .column(schema::big_integer_null("size"))
                .column(schema::string_len_null("storage_key", 255))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at"))
                .column(schema::timestamp_with_time_zone_null("expires_at")),
        );
        plan.create_index(
            Index::new("forms_exports_form_idx").on("forms_exports", ["form_id", "id"]),
        );
        plan.create_index(
            Index::new("forms_exports_expires_idx").on("forms_exports", ["expires_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("forms_exports");
    }
}
