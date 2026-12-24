//! Migrations of bulk import and export added after `m0001`.

use crate::migration::{Alter, Index, Migration, Plan, Table, schema};

/// The values of the sentences bulk import keeps (`kernel_import_errors.params`, `kernel_imports.error_params`, JSON):
/// the sentence is stored as its template and told in the language of whoever reads it. Rows already there (`NULL`) keep
/// their finished English sentence.
pub(crate) struct ImportErrorParams;

impl Migration for ImportErrorParams {
    fn name(&self) -> &'static str {
        "m0010_import_error_params"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("kernel_import_errors").add_column(schema::text_null("params")),
        );
        plan.alter_table(
            Alter::table("kernel_imports").add_column(schema::text_null("error_params")),
        );
    }

    // Lùi: câu của lượt nhập mới còn lại dạng mẫu chưa điền (`{max}`) tới khi job dọn xoá lượt đó — chỉ là chữ hiển
    // thị, `code` và cột vẫn đủ.
    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_imports").drop_column("error_params"));
        plan.alter_table(Alter::table("kernel_import_errors").drop_column("params"));
    }
}

/// Bulk export (`ops::exports`): the runs. Their files are in the program's file storage.
pub(crate) struct RowExports;

impl Migration for RowExports {
    fn name(&self) -> &'static str {
        "m0011_row_exports"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_exports")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("exporter", 128))
                .column(schema::string_len("status", 16))
                .column(schema::uuid("created_by"))
                .column(schema::uuid_null("attempt"))
                .column(schema::text_null("reach"))
                .column(schema::big_integer("rows_written"))
                .column(schema::big_integer_null("file_size"))
                .column(schema::string_len_null("error_code", 128))
                .column(schema::text_null("error_message"))
                .column(schema::text_null("error_params"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .column(schema::timestamp_with_time_zone_null("started_at"))
                .column(schema::timestamp_with_time_zone_null("finished_at"))
                .column(schema::timestamp_with_time_zone("expires_at")),
        );
        // Danh sách lượt của khách (quản trị) và của một người, mới trước.
        plan.create_index(
            Index::new("kernel_exports_tenant_idx").on("kernel_exports", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("kernel_exports_creator_idx")
                .on("kernel_exports", ["tenant_id", "created_by", "id"]),
        );
        // Job dọn của khách tìm lượt hết hạn.
        plan.create_index(
            Index::new("kernel_exports_expires_idx")
                .on("kernel_exports", ["tenant_id", "expires_at", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_exports");
    }
}
