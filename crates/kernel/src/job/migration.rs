//! The job table of a module, `<module>_jobs` (job queue), in its current shape.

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

// Sổ bảng job có cột `hidden`, đọc từ schema thật ở `Modules::check_records` (sau migration); chỉ thêm. Bước `h0003`
// thêm cột ngay sau lần tạo bảng ĐẦU TIÊN; module (có thể ở repo khác) bỏ rồi tạo lại bảng job ở migration sau thì bảng
// mới không có cột — kernel khi đó không ghi, không lọc theo cột (như cột nguồn của event), và từ chối xếp job ẩn vào
// bảng đó (không lặng lẽ xếp thành job khách thấy được).
static HIDDEN_TABLES: std::sync::OnceLock<std::sync::RwLock<std::collections::BTreeSet<String>>> =
    std::sync::OnceLock::new();

fn hidden_tables() -> &'static std::sync::RwLock<std::collections::BTreeSet<String>> {
    HIDDEN_TABLES.get_or_init(Default::default)
}

/// Whether the job table `table` has the [`HIDDEN`] column (per the live schema read at startup).
pub(crate) fn carries_hidden(table: &str) -> bool {
    hidden_tables().read().unwrap_or_else(std::sync::PoisonError::into_inner).contains(table)
}

/// Registers every job table of the live schema of `database` that has the [`HIDDEN`] column. Called by
/// `Modules::check_records`, after the migrations.
pub(crate) async fn register_live_hidden_tables(
    database: &crate::database::Database,
) -> Result<(), String> {
    use sea_orm::ConnectionTrait as _;
    // Database chính (`fresh_connection`), không pool đọc: bản sao đọc trễ chưa có cột vừa thêm thì bảng lọt khỏi sổ.
    // Sổ thiếu bảng thì nơi lọc job ẩn hỏi lại database ([`visible`]) — không bao giờ coi "không có trong sổ" là
    // "không có job ẩn".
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
    let mut tables = hidden_tables().write().unwrap_or_else(std::sync::PoisonError::into_inner);
    for row in &rows {
        let name: String = row.try_get("", "name").map_err(|error| error.to_string())?;
        if name.ends_with("_jobs") {
            tables.insert(name);
        }
    }
    Ok(())
}

/// Whether the job table `table` has the [`HIDDEN`] column: per the register, and when it is not there, asked of the
/// database through `connection` (a table registered late, or read on a lagging replica at startup); a positive answer
/// is registered.
pub(crate) async fn has_hidden<C: sea_orm::ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<bool, Error> {
    if carries_hidden(table) {
        return Ok(true);
    }
    let backend = connection.get_database_backend();
    let sql = match backend {
        sea_orm::DbBackend::Postgres => {
            "SELECT 1 AS found FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = $1 AND column_name = 'hidden'"
        }
        _ => "SELECT 1 AS found FROM pragma_table_info(?) WHERE name = 'hidden'",
    };
    let found = connection
        .query_one_raw(crate::database::statement(backend, sql, [table.into()]))
        .await?
        .is_some();
    if found {
        hidden_tables()
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(table.to_owned());
    }
    Ok(found)
}

/// The condition "the job is not hidden" on job table `table` read through `connection`: `hidden` is `NULL` or
/// `FALSE` (only `TRUE` hides); `None` when the table has no such column (no job there can be hidden — see
/// [`has_hidden`]).
pub(crate) async fn visible<C: sea_orm::ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Option<sea_orm::sea_query::Condition>, Error> {
    use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
    Ok(has_hidden(connection, table).await?.then(|| {
        Condition::any()
            .add(Expr::col(Alias::new(HIDDEN)).is_null())
            .add(Expr::col(Alias::new(HIDDEN)).eq(false))
    }))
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
