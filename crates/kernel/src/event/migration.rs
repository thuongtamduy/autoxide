//! The event table of a module, `<module>_events` (transactional outbox), in its current shape.

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::schema;
use crate::migration::{DataStep, Index, Plan, Table};

/// The request id column (`RequestOrigin::request_id`), added by the helper upgrade [`add_origin_columns`].
pub(crate) const REQUEST_ID: &str = "request_id";
/// The client address column, text (`203.0.113.9`, `2001:db8::1`): the longest IPv6 text form is 45 characters.
pub(crate) const CLIENT_IP: &str = "client_ip";
/// The client source port column.
pub(crate) const CLIENT_PORT: &str = "client_port";

/// The three origin columns.
pub(crate) const ORIGIN_COLUMN_NAMES: [&str; 3] = [REQUEST_ID, CLIENT_IP, CLIENT_PORT];

/// The origin columns and their type, the same text on both databases.
const ORIGIN_COLUMNS: [(&str, &str); 3] =
    [(REQUEST_ID, "VARCHAR(64)"), (CLIENT_IP, "VARCHAR(45)"), (CLIENT_PORT, "INTEGER")];

/// Whether the actor's call came through the MCP endpoint (`Actor::via_mcp`), added by the helper upgrade
/// [`add_via_mcp_column`]. `NULL`: it did not, or the event is older than the column.
pub(crate) const VIA_MCP: &str = "actor_via_mcp";
const VIA_MCP_COLUMN: [(&str, &str); 1] = [(VIA_MCP, "BOOLEAN")];

/// Adds the steps that create `<module>_events` to `plan`. Modules call it through
/// [`helper_tables`](crate::migration::helper_tables).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.create_table(
        Table::new(&table)
            // `tenant_id` đứng đầu: mọi truy vấn của một khách đi theo index.
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("name", 128))
            .column(schema::uuid_null("actor_user_id"))
            // Người nhận của event chỉ tới một người (`EventInfo::to_recipient`), chép từ `recipient` của payload: luồng
            // thời gian thực đọc bù tin của một người theo index, không quét hộp thư của cả khách.
            .column(schema::uuid_null("recipient_user_id"))
            .column(schema::uuid_null("actor_api_key_id"))
            .column(schema::string_len_null("subject", 200))
            // JSON dạng chữ: chạy giống nhau trên SQLite và Postgres.
            .column(schema::text("payload"))
            .column(schema::timestamp_with_time_zone("occurred_at"))
            // Phần giao event.
            .column(schema::integer("attempts"))
            .column(schema::timestamp_with_time_zone("next_attempt_at"))
            .column(schema::timestamp_with_time_zone_null("claimed_until"))
            .column(schema::timestamp_with_time_zone_null("delivered_at"))
            .column(schema::timestamp_with_time_zone_null("failed_at"))
            .column(schema::text_null("last_error"))
            // `system` / `user` / `public`: event do người lạ gây ra (form công khai) khác event của hệ thống.
            .column(schema::string_len_null("actor_kind", 16))
            // Đường người làm vào khách (`direct` / `delegation` / `support`) và ID của lượt vào đó.
            .column(schema::string_len_null("actor_access", 16))
            .column(schema::uuid_null("actor_access_id"))
            // `traceparent` (W3C) của request ghi event: lượt giao nối vào trace của request.
            .column(schema::string_len_null("traceparent", 64)),
    );
    // Luồng thời gian thực đọc bù tin riêng của một người (lọc khách + người nhận, theo thứ tự ID).
    plan.create_index(
        Index::new(format!("{table}_recipient_idx"))
            .on(&table, ["tenant_id", "recipient_user_id", "id"]),
    );
    // Bộ phát tìm event chưa giao của mọi khách theo thời điểm được thử lại.
    plan.create_index(
        Index::new(format!("{table}_pending_sweep_idx"))
            .on(&table, ["delivered_at", "failed_at", "next_attempt_at"]),
    );
}

/// Adds the step that drops `<module>_events` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(super::table_name(module));
}

/// Helper upgrade `h0002_events_request_origin`: adds the nullable columns `request_id`, `client_ip`, `client_port`
/// (where the request that recorded an event came from) to `<module>_events`. Re-runnable: adds only the columns
/// missing.
pub(crate) fn add_origin_columns(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.data(NullableColumns { table, columns: &ORIGIN_COLUMNS, add: true });
}

/// The `down` of [`add_origin_columns`]: drops the columns that exist.
pub(crate) fn drop_origin_columns(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.data(NullableColumns { table, columns: &ORIGIN_COLUMNS, add: false });
}

/// Helper upgrade `h0004_events_via_mcp`: adds the nullable column [`VIA_MCP`] to `<module>_events`. Re-runnable.
pub(crate) fn add_via_mcp_column(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.data(NullableColumns { table, columns: &VIA_MCP_COLUMN, add: true });
}

/// The `down` of [`add_via_mcp_column`].
pub(crate) fn drop_via_mcp_column(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.data(NullableColumns { table, columns: &VIA_MCP_COLUMN, add: false });
}

// Bước dữ liệu thay vì `Alter`: SQLite không có `ADD COLUMN IF NOT EXISTS`, mà bước nâng cấp bảng phụ phải chạy lại
// được trên cả hai database — nên đọc cột đang có từ catalog rồi chỉ thêm (hay bỏ) cột còn thiếu (hay còn đó).
struct NullableColumns {
    table: String,
    // Tên và kiểu, cùng chữ trên cả hai database.
    columns: &'static [(&'static str, &'static str)],
    add: bool,
}

#[async_trait::async_trait]
impl DataStep for NullableColumns {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let present = columns_of(db, &self.table).await?;
        // Module đã bỏ hẳn bảng event ở migration sau: không còn gì để nâng cấp.
        if present.is_empty() {
            return Ok(());
        }
        for (column, kind) in self.columns {
            let exists = present.iter().any(|name| name == column);
            // Tên bảng do kernel dựng (`<module>_events`, tên module đã kiểm là định danh), không do người dùng nhập.
            let statement = match (self.add, exists) {
                (true, false) => {
                    format!("ALTER TABLE \"{}\" ADD COLUMN \"{column}\" {kind} NULL", self.table)
                }
                (false, true) => format!("ALTER TABLE \"{}\" DROP COLUMN \"{column}\"", self.table),
                _ => continue,
            };
            db.sql(&statement).execute().await?;
        }
        Ok(())
    }
}

/// The columns of `table`, from the catalog of either database.
pub(crate) async fn columns_of(db: &MigrationDb<'_>, table: &str) -> Result<Vec<String>, Error> {
    let query = match db.backend() {
        crate::config::DatabaseBackend::Postgres => {
            "SELECT column_name::text AS name FROM information_schema.columns \
             WHERE table_schema = CURRENT_SCHEMA() AND table_name = :table"
        }
        crate::config::DatabaseBackend::Sqlite => "SELECT name FROM pragma_table_info(:table)",
    };
    let rows = db.sql(query).bind("table", table.to_owned()).all::<(String,)>().await?;
    Ok(rows.into_iter().map(|(name,)| name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use crate::migration::{HelperTable, Migrator, ModuleMigrations, test_migration};
    use autoxide_testkit::TestDatabase;

    const UPGRADES: [&str; 2] = ["h0002_events_request_origin", "h0004_events_via_mcp"];

    fn demo() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new(
            "demo",
            vec![test_migration(
                "m0001_events",
                |plan| crate::migration::helper_tables(plan, "demo", &[HelperTable::Events]),
                |plan| crate::migration::drop_helper_tables(plan, "demo", &[HelperTable::Events]),
            )],
        )])
        .unwrap()
    }

    async fn connect(test: &TestDatabase) -> Database {
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        Database::connect(&config.database).await.unwrap()
    }

    async fn added_columns(database: &Database) -> Vec<String> {
        let transaction = database.begin_write().await.unwrap();
        let columns = columns_of(&MigrationDb::of(&transaction), "demo_events").await.unwrap();
        transaction.rollback().await.unwrap();
        let mut found: Vec<String> = columns
            .into_iter()
            .filter(|name| {
                ORIGIN_COLUMNS.iter().chain(&VIA_MCP_COLUMN).any(|(column, _)| column == name)
            })
            .collect();
        found.sort();
        found
    }

    async fn run(database: &Database, step: fn(&mut Plan, &str)) {
        let transaction = database.begin_write().await.unwrap();
        let mut plan = Plan::new(database.backend());
        step(&mut plan, "demo");
        plan.run(&transaction).await.unwrap();
        transaction.commit().await.unwrap();
    }

    // Database của bản cũ (bảng event chưa có cột nguồn, cột "qua MCP"): `up` thêm đúng hai bước `h…` và bốn cột; chạy lại
    // các bước đó không lỗi; `down` gỡ các cột trước khi bỏ bảng; lên lại như database mới.
    #[tokio::test]
    async fn nang_cap_bang_event_them_cot() {
        TestDatabase::run(async |test| {
            let database = connect(test).await;
            let migrator = demo();
            let old = |_: &str, name: &str| !UPGRADES.contains(&name);
            migrator.up_where(&database, &old).await.unwrap();
            assert!(added_columns(&database).await.is_empty());

            let done = migrator.up(&database).await.unwrap();
            let names: Vec<&str> = done.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(names, UPGRADES);
            let all = [VIA_MCP, "client_ip", "client_port", "request_id"];
            assert_eq!(added_columns(&database).await, all);

            // Chạy lại cả hai chiều: không lỗi, chỉ đổi cột còn thiếu / còn đó.
            for _ in 0..2 {
                run(&database, add_origin_columns).await;
                run(&database, add_via_mcp_column).await;
            }
            assert_eq!(added_columns(&database).await, all);
            for _ in 0..2 {
                run(&database, drop_origin_columns).await;
                run(&database, drop_via_mcp_column).await;
            }
            assert!(added_columns(&database).await.is_empty());
            run(&database, add_origin_columns).await;
            run(&database, add_via_mcp_column).await;

            let reverted = migrator.down(&database, "demo", 3).await.unwrap();
            let names: Vec<&str> = reverted.iter().map(|state| state.name.as_str()).collect();
            assert_eq!(names, [UPGRADES[1], UPGRADES[0], "m0001_events"]);
            migrator.up(&database).await.unwrap();
            assert_eq!(added_columns(&database).await, all);
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
