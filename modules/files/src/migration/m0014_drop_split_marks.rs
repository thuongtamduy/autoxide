//! Drops the marks a split of version 0.9 left, which nothing reads any more: `files_file.copied_from` and
//! `files_attachments.lent_elsewhere`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_drop_split_marks"
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ 0.9 trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
        plan.alter_table(Alter::table("files_file").drop_column("copied_from"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table("files_attachments").drop_column("lent_elsewhere"));
    }

    // Cột trở lại rỗng (NULL là "không phải bản chép", "không mượn ở khách khác"). Dựng lại cả bảng để cột về đúng chỗ cũ:
    // schema sau khi lùi giống hệt schema của bản 0.9.
    fn down(&self, plan: &mut Plan) {
        let lent = schema::boolean_null("lent_elsewhere");
        plan.alter_table(Alter::table("files_attachments").add_column(lent));
        plan.rebuild_table(Rebuild::to(attachments()));
        plan.alter_table(Alter::table("files_file").add_column(schema::text_null("copied_from")));
        plan.rebuild_table(Rebuild::to(files()));
    }
}

/// `files_attachments` of 0.9.
fn attachments() -> Table {
    Table::new("files_attachments")
        .column(schema::uuid("tenant_id"))
        .column(schema::string_len("record", 200))
        .column(schema::uuid("file_id"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::string_len_null("hidden", 10))
        .column(schema::boolean_null("kept"))
        .column(schema::boolean_null("borrowed"))
        .column(schema::boolean_null("lent_elsewhere"))
        .column(schema::string_len_null("stored_key", 100))
        .primary_key(["tenant_id", "record", "file_id"])
}

/// `files_file` of 0.9.
fn files() -> Table {
    Table::new("files_file")
        .column(schema::uuid("tenant_id"))
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("owner_id"))
        .column(schema::string_len("name", 255))
        .column(schema::string_len("content_type", 255))
        .column(schema::big_integer("size"))
        .column(schema::string_len("sha256", 64))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::string_len("scan_status", 16))
        .column(schema::string_len_null("scan_threat", 255))
        .column(schema::timestamp_with_time_zone_null("scanned_at"))
        .column(schema::uuid_null("scan_id"))
        .soft_delete()
        .column(schema::timestamp_with_time_zone("updated_at").default("1970-01-01T00:00:00+00:00"))
        .column(schema::string("search_text").default(""))
        .column(schema::timestamp_with_time_zone_null("published_at"))
        .column(schema::timestamp_with_time_zone_null("withheld_at"))
        .column(schema::text_null("copied_from"))
        .column(schema::big_integer_null("width"))
        .column(schema::big_integer_null("height"))
        .column(schema::timestamp_with_time_zone_null("expires_at"))
}
