//! Migrations of bulk import and export added after `m0001`.

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::{Alter, DataStep, Index, Migration, Plan, Table, schema};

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

/// The filters a bulk export was started with (`kernel_exports.filters`, JSON; `NULL`: none).
pub(crate) struct RowExportFilters;

impl Migration for RowExportFilters {
    fn name(&self) -> &'static str {
        "m0012_row_export_filters"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("kernel_exports").add_column(schema::text_null("filters")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.data(StopFilteredExports);
        plan.alter_table(Alter::table("kernel_exports").drop_column("filters"));
    }
}

/// Drops the runs with filters that have not ended: without the column they would write a file of every row.
struct StopFilteredExports;

#[async_trait::async_trait]
impl DataStep for StopFilteredExports {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: lùi migration, xoá lượt còn mở có bộ lọc của mọi khách (file viết dở thì job dọn của khách xoá).
        db.sql(
            "DELETE FROM kernel_exports WHERE filters IS NOT NULL AND status IN ('queued', 'running')",
        )
        .execute()
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait as _;

    use crate::config::{Config, ConfigReader, ConfigSource};
    use crate::database::Database;
    use crate::migration::{Migrator, ModuleMigrations};

    // Lùi `m0012`: lượt còn mở có bộ lọc phải mất (bản cũ sẽ xuất nó ra đủ mọi dòng); lượt khác giữ nguyên.
    #[tokio::test]
    async fn lui_bo_loc_xoa_luot_con_mo_co_bo_loc() {
        TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = ConfigReader::new(&source);
            let config = Config::read(&mut reader);
            let (config, _) = reader.finish(config).unwrap();
            let database = Database::connect(&config.database).await.unwrap();
            let migrations = crate::ops::builtin::migrations;
            let migrator =
                Migrator::new(vec![ModuleMigrations::new("kernel", migrations())]).unwrap();
            migrator.up(&database).await.unwrap();
            let write = database.write();
            for (n, status, filters) in [
                (1, "queued", "'{}'"),
                (2, "running", "'{}'"),
                (3, "succeeded", "'{}'"),
                (4, "queued", "NULL"),
            ] {
                let id = format!("00000000-0000-0000-0000-00000000000{n}");
                let at = "'2026-12-25 00:00:00+00:00'";
                write
                    .execute_unprepared(&format!(
                        "INSERT INTO kernel_exports (id, tenant_id, exporter, status, created_by, rows_written, \
                         created_at, updated_at, expires_at, filters) VALUES ('{id}', '{id}', 'lab.items', \
                         '{status}', '{id}', {n}, {at}, {at}, {at}, {filters})"
                    ))
                    .await
                    .unwrap();
            }
            let after = migrations()
                .iter()
                .rev()
                .position(|migration| migration.name() == "m0012_row_export_filters")
                .unwrap();
            migrator.down(&database, "kernel", u32::try_from(after + 1).unwrap()).await.unwrap();
            let select = sea_orm::Statement::from_string(
                write.get_database_backend(),
                "SELECT rows_written FROM kernel_exports ORDER BY rows_written",
            );
            let rows = write.query_all_raw(select).await.unwrap();
            let left: Vec<i64> =
                rows.iter().map(|row| row.try_get("", "rows_written").unwrap()).collect();
            assert_eq!(left, [3, 4]);
            migrator.up(&database).await.unwrap();
        })
        .await
        .unwrap();
    }
}
