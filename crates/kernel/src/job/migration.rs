//! The job table of a module, `<module>_jobs` (job queue): the shape its first migration creates; the kernel's helper
//! upgrades (`h0001_jobs_dead_letter_idx`, `h0003_jobs_hidden`, `crate::migration::helpers`) add to it afterwards.

use crate::db::{MigrationDb, SqlQueries as _};
use crate::error::Error;
use crate::migration::schema;
use crate::migration::{DataStep, Index, Plan, Table};

/// The column that hides a job from the tenant's own staff (`EnqueueOptions::hidden`): `TRUE`, or `NULL` for a job
/// they see. Added by the helper upgrade [`add_hidden_column`].
pub(crate) const HIDDEN: &str = "hidden";

/// Adds the steps that create `<module>_jobs` to `plan`. Modules call it through
/// [`helper_tables`](crate::migration::helper_tables).
pub(crate) fn create_table(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.create_table(
        Table::new(&table)
            // `tenant_id` đứng đầu: mọi truy vấn của một khách đi theo index.
            .column(schema::uuid("tenant_id"))
            .column(schema::pk_uuid("id"))
            .column(schema::string_len("kind", 128))
            // JSON dạng chữ: chạy giống nhau trên SQLite và Postgres.
            .column(schema::text("payload"))
            // Chạy được từ lúc này (hẹn giờ, hoặc chờ sau lần lỗi).
            .column(schema::timestamp_with_time_zone("run_at"))
            .column(schema::integer("attempts"))
            .column(schema::integer("max_attempts"))
            // Worker đang giữ job và tới lúc nào; hết hạn thì worker khác lấy.
            .column(schema::string_len_null("claimed_by", 64))
            .column(schema::timestamp_with_time_zone_null("claimed_until"))
            .column(schema::timestamp_with_time_zone_null("completed_at"))
            // Hỏng hẳn sau `max_attempts` lần: dead-letter queue.
            .column(schema::timestamp_with_time_zone_null("failed_at"))
            .column(schema::text_null("last_error"))
            // Khoá chống trùng trong một khách (vd mỗi khoảng của lịch định kỳ một job). `NULL` nhiều dòng cùng lúc
            // được, trên cả hai database.
            .column(schema::string_len_null("unique_key", 200))
            .column(schema::timestamp_with_time_zone("created_at"))
            // `traceparent` (W3C) của request xếp job: lần chạy nối vào trace của request.
            .column(schema::string_len_null("traceparent", 64)),
    );
    // Worker quét mọi khách tìm job tới lượt; lấy job của một khách theo index riêng.
    plan.create_index(
        Index::new(format!("{table}_pending_sweep_idx"))
            .on(&table, ["completed_at", "failed_at", "run_at"]),
    );
    plan.create_index(
        Index::new(format!("{table}_tenant_pending_idx"))
            .on(&table, ["tenant_id", "completed_at", "failed_at", "run_at"]),
    );
    plan.create_index(
        Index::unique(format!("{table}_unique_key")).on(&table, ["tenant_id", "unique_key"]),
    );
}

/// Adds the step that drops `<module>_jobs` to `plan`.
pub(crate) fn drop_table(plan: &mut Plan, module: &str) {
    plan.drop_table(super::table_name(module));
}

/// Helper upgrade `h0001_jobs_dead_letter_idx`: the index of the dead-letter list of one tenant (jobs that failed for
/// good, by id) — a partial index over those rows only, so it stays small and costs nothing to the jobs that run well.
pub(crate) fn add_dead_letter_index(plan: &mut Plan, module: &str) {
    let table = super::table_name(module);
    plan.create_index(
        Index::new(dead_letter_index(&table))
            .on(&table, ["tenant_id", "id"])
            .filter("\"failed_at\" IS NOT NULL AND \"completed_at\" IS NULL")
            .if_not_exists(),
    );
}

/// The `down` of [`add_dead_letter_index`].
pub(crate) fn drop_dead_letter_index(plan: &mut Plan, module: &str) {
    // `IF EXISTS`: cùng câu trên cả hai database; chạy lại không lỗi.
    plan.sql(format!("DROP INDEX IF EXISTS \"{}\"", dead_letter_index(&super::table_name(module))));
}

/// Name of the dead-letter index of the job table `table`.
pub(crate) fn dead_letter_index(table: &str) -> String {
    format!("{table}_dead_letter_idx")
}

// Sổ (database, bảng job) có cột `hidden`, theo từng database đang mở (`Database::instance`): hai placement cùng bộ
// migration vẫn có thể khác schema (module bỏ rồi tạo lại bảng job: database cũ nâng lên thì bảng tạo lại có cột,
// placement mới thì không). Đọc database chính lúc khởi động (`Modules::check_records`), thêm dần khi nơi lọc hỏi lại
// database; chỉ ghi kết quả dương — "không có trong sổ" luôn hỏi lại, không bao giờ nghĩa là "không có job ẩn".
static HIDDEN_TABLES: std::sync::OnceLock<
    std::sync::RwLock<std::collections::BTreeSet<(u64, String)>>,
> = std::sync::OnceLock::new();

fn hidden_tables() -> &'static std::sync::RwLock<std::collections::BTreeSet<(u64, String)>> {
    HIDDEN_TABLES.get_or_init(Default::default)
}

/// Most entries the register holds: a placement closed and opened again (`AUTOXIDE_TENANCY_MAX_OPEN_DATABASES`) comes
/// back under a new instance; past this the register starts over (it only spares a question to the database).
const REGISTER_MAX: usize = 4096;

fn remember(database: &crate::database::Database, table: &str) {
    let mut tables = hidden_tables().write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if tables.len() >= REGISTER_MAX {
        tables.clear();
    }
    tables.insert((database.instance(), table.to_owned()));
}

/// Registers every job table of the live schema of `database` that has the [`HIDDEN`] column. Called by
/// `Modules::check_records`, after the migrations.
pub(crate) async fn register_live_hidden_tables(
    database: &crate::database::Database,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ chưa có cột vừa thêm.
    let connection = database.fresh_connection();
    let backend = connection.get_database_backend();
    let sql = match backend {
        sea_orm::DbBackend::Postgres => {
            "SELECT table_name::text AS name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND column_name = 'hidden'"
        }
        _ => {
            "SELECT m.name AS name FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type = 'table' AND p.name = 'hidden'"
        }
    };
    let rows = connection
        .query_all_raw(crate::database::statement(backend, sql, Vec::<sea_orm::Value>::new()))
        .await
        .map_err(|error| error.to_string())?;
    for row in &rows {
        let name: String = row.try_get("", "name").map_err(|error| error.to_string())?;
        if name.ends_with("_jobs") {
            remember(database, &name);
        }
    }
    Ok(())
}

/// Whether job table `table` has the [`HIDDEN`] column, asked of the database through `connection` (no register:
/// the caller's transaction, for a write that needs to know).
pub(crate) async fn has_hidden_live<C: sea_orm::ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<bool, Error> {
    let backend = connection.get_database_backend();
    let sql = match backend {
        // `pg_attribute` theo `to_regclass` (bảng theo `search_path`, như câu lệnh của kernel): rẻ hơn view
        // `information_schema.columns`.
        sea_orm::DbBackend::Postgres => {
            "SELECT 1 AS found FROM pg_attribute \
             WHERE attrelid = to_regclass($1) AND attname = 'hidden' AND NOT attisdropped"
        }
        _ => "SELECT 1 AS found FROM pragma_table_info(?) WHERE name = 'hidden'",
    };
    Ok(connection
        .query_one_raw(crate::database::statement(backend, sql, [table.into()]))
        .await?
        .is_some())
}

/// Whether job table `table` of `database` has the [`HIDDEN`] column: per the register of that database, else asked of
/// its primary (a positive answer is registered).
pub(crate) async fn has_hidden(
    database: &crate::database::Database,
    table: &str,
) -> Result<bool, Error> {
    let known = hidden_tables()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&(database.instance(), table.to_owned()));
    if known {
        return Ok(true);
    }
    let found = has_hidden_live(database.fresh_connection(), table).await?;
    if found {
        remember(database, table);
    }
    Ok(found)
}

/// The condition "the job is not hidden" on job table `table` of `database`: `hidden` is `NULL` or `FALSE` (only
/// `TRUE` hides); `None` when the table has no such column (no job there can be hidden — see [`has_hidden`]).
pub(crate) async fn visible(
    database: &crate::database::Database,
    table: &str,
) -> Result<Option<sea_orm::sea_query::Condition>, Error> {
    use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
    Ok(has_hidden(database, table).await?.then(|| {
        Condition::any()
            .add(Expr::col(Alias::new(HIDDEN)).is_null())
            .add(Expr::col(Alias::new(HIDDEN)).eq(false))
    }))
}

/// Whether job `id` of tenant `tenant` in table `table` of `database` is hidden from the tenant's staff, read through
/// `connection` (the caller's transaction): `false` when the table has no [`HIDDEN`] column or no such row.
pub(crate) async fn is_hidden<C: sea_orm::ConnectionTrait>(
    database: &crate::database::Database,
    connection: &C,
    table: &str,
    tenant: uuid::Uuid,
    id: uuid::Uuid,
) -> Result<bool, Error> {
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    if !has_hidden(database, table).await? {
        return Ok(false);
    }
    let select = Query::select()
        .column(Alias::new(HIDDEN))
        .from(Alias::new(table))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    Ok(match connection.query_one(&select).await? {
        Some(row) => row.try_get::<Option<bool>>("", HIDDEN)? == Some(true),
        None => false,
    })
}

/// Helper upgrade `h0003_jobs_hidden`: the [`HIDDEN`] column (nullable: rows of a running older version stay visible).
pub(crate) fn add_hidden_column(plan: &mut Plan, module: &str) {
    plan.data(HiddenColumn { table: super::table_name(module), add: true });
}

/// The `down` of [`add_hidden_column`].
pub(crate) fn drop_hidden_column(plan: &mut Plan, module: &str) {
    plan.data(HiddenColumn { table: super::table_name(module), add: false });
}

// Bước dữ liệu thay vì `Alter`: SQLite không có `ADD COLUMN IF NOT EXISTS`, mà bước nâng cấp bảng phụ phải chạy lại
// được trên cả hai database — đọc cột đang có từ catalog rồi chỉ thêm (hay bỏ) khi cần.
struct HiddenColumn {
    table: String,
    add: bool,
}

#[async_trait::async_trait]
impl DataStep for HiddenColumn {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let exists = crate::event::migration::columns_of(db, &self.table)
            .await?
            .iter()
            .any(|name| name == HIDDEN);
        // Tên bảng do kernel dựng (`<module>_jobs`, tên module đã kiểm là định danh), không do người dùng nhập.
        let statement = match (self.add, exists) {
            (true, false) => {
                format!("ALTER TABLE \"{}\" ADD COLUMN \"{HIDDEN}\" BOOLEAN NULL", self.table)
            }
            (false, true) => format!("ALTER TABLE \"{}\" DROP COLUMN \"{HIDDEN}\"", self.table),
            _ => return Ok(()),
        };
        db.sql(&statement).execute().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_testkit::TestDatabase;
    use sea_orm::ConnectionTrait as _;

    async fn connect(test: &TestDatabase) -> crate::database::Database {
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        crate::database::Database::connect(&config.database).await.unwrap()
    }

    // Sổ cột `hidden` theo từng database đang mở: database này thấy cột thì không làm database khác (cùng tên bảng,
    // schema khác — bảng job tạo lại) bị coi là có cột. Không có trong sổ thì hỏi lại database.
    #[tokio::test]
    async fn so_cot_an_theo_tung_database() {
        TestDatabase::run(async |test| {
            let first = connect(test).await;
            let second = connect(test).await;
            assert_ne!(first.instance(), second.instance());
            let create =
                "CREATE TABLE hide_test_jobs (id INTEGER PRIMARY KEY, hidden BOOLEAN NULL)";
            first.write().execute_unprepared(create).await.unwrap();
            assert!(has_hidden(&first, "hide_test_jobs").await.unwrap());
            first.write().execute_unprepared("DROP TABLE hide_test_jobs").await.unwrap();
            first
                .write()
                .execute_unprepared("CREATE TABLE hide_test_jobs (id INTEGER PRIMARY KEY)")
                .await
                .unwrap();
            assert!(
                !has_hidden(&second, "hide_test_jobs").await.unwrap(),
                "asked again, not taken from the other"
            );
            assert!(visible(&second, "hide_test_jobs").await.unwrap().is_none());
            first.write().execute_unprepared("DROP TABLE hide_test_jobs").await.unwrap();
            first.close().await.unwrap();
            second.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
