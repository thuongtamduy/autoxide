// Đo dữ liệu một lần lùi sẽ mất (chạy thử của `host::migration::rollback_plan`), không giữ lock lâu trên database đang chạy:
//
// - SQLite: chép database bằng `VACUUM INTO` vào một thư mục riêng (0700) cạnh file database, chạy các `down` trên
//   bản sao (0600), xoá cả thư mục (guard `Drop`). Database thật không bị khoá ghi. Lượt chạy thật (máy chủ đã dừng)
//   đo thẳng trên database trong transaction rồi huỷ, không chép — trừ khi một `down` dựng lại bảng
//   (`Plan::rebuild_table`): bước đó cần tắt foreign key, chỉ làm được ngoài transaction, nên đo trên bản sao.
// - Postgres: chạy các `down` trong một transaction REPEATABLE READ rồi huỷ, với `SET LOCAL lock_timeout` /
//   `statement_timeout`:
//   bảng đang bận thì dừng sau `lock_timeout` và báo rõ, không đứng chờ chặn các request khác. Trong lúc chạy,
//   lệnh DDL giữ ACCESS EXCLUSIVE trên bảng nó đổi tới khi huỷ transaction.
//
// Chụp shape (bảng → cột → mặc định) một lần trước và một lần sau. Mất: bảng biến mất (đếm dòng), cột biến mất (đếm
// giá trị khác NULL và khác mặc định của cột — cột chỉ toàn giá trị mặc định thì lùi không mất gì), và bảng còn đó
// mà ít dòng hơn (`DELETE` hay bỏ rồi tạo lại trong `down`). Bảng bị bỏ thì không tính thêm cột của nó.

use std::collections::BTreeMap;
use std::time::Duration;

use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
use sea_orm::{
    ConnectionTrait, DbBackend, DbErr, RuntimeErr, SqlxSqliteConnector, TransactionSession as _,
    TransactionTrait,
};

use super::super::migrator::Direction;
use super::super::{Entry, ModuleMigrations, Plan, history};
use super::{LostData, RollbackStep};
use crate::config::DatabaseBackend;
use crate::database::Database;
use crate::error::Error;

/// How the dry run of a rollback measures. On Postgres it runs the schema `down`s inside a transaction that is
/// rolled back, on the live database, bounded by the two timeouts. On SQLite it works on a private copy of the
/// database, unless the servers are stopped ([`servers_stopped`](Self::servers_stopped)): then directly inside a
/// rolled-back transaction, without a copy (a `down` that rebuilds a table still needs the copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DryRunLimits {
    /// Longest wait for a lock on a table another session uses (`lock_timeout`). Never zero: on Postgres zero
    /// means waiting forever.
    pub lock_timeout: Duration,
    /// Longest run of one statement (`statement_timeout`).
    pub statement_timeout: Duration,
    /// No server uses the database (the real run of a rollback, after `--yes`).
    pub servers_stopped: bool,
}

impl DryRunLimits {
    /// Limits with these two timeouts, servers still running.
    pub fn new(lock_timeout: Duration, statement_timeout: Duration) -> Self {
        DryRunLimits { lock_timeout, statement_timeout, servers_stopped: false }
    }

    /// The same limits once every server is stopped.
    #[must_use]
    pub fn with_servers_stopped(mut self) -> Self {
        self.servers_stopped = true;
        self
    }
}

impl Default for DryRunLimits {
    fn default() -> Self {
        DryRunLimits::new(Duration::from_secs(2), Duration::from_secs(60))
    }
}

// Bảng → cột → biểu thức mặc định (như catalog ghi, dùng lại nguyên văn trong SQL của chính database đó).
type Shape = BTreeMap<String, BTreeMap<String, Option<String>>>;

pub(super) async fn measure(
    database: &Database,
    steps: &[(&ModuleMigrations, Entry)],
    limits: DryRunLimits,
) -> Result<(Vec<LostData>, Vec<RollbackStep>), DbErr> {
    let modules: Vec<&str> = steps.iter().map(|(set, _)| set.module).collect();
    let backend = database.write().get_database_backend();
    let (before, after, shrunk, unmeasured) = match backend {
        DbBackend::Sqlite if limits.servers_stopped && !rebuilds_a_table(steps) => {
            // Máy chủ đã dừng: đo thẳng trong transaction rồi huỷ, không chép lại database.
            let transaction = database.begin_write().await?;
            let outcome = run_downs(&transaction, steps, &modules).await;
            transaction.rollback().await?;
            outcome?
        }
        DbBackend::Sqlite => on_sqlite_copy(database, steps, &modules).await?,
        _ => {
            // REPEATABLE READ: đếm trước và sau trên cùng một ảnh dữ liệu, dữ liệu đang được ghi không làm sai phép đo.
            let transaction = database
                .write()
                .begin_with_config(Some(sea_orm::IsolationLevel::RepeatableRead), None)
                .await?;
            let timeouts = format!(
                "SET LOCAL lock_timeout = '{}ms'; SET LOCAL statement_timeout = '{}ms'",
                limits.lock_timeout.as_millis().max(1),
                limits.statement_timeout.as_millis().max(1)
            );
            transaction.execute_unprepared(&timeouts).await?;
            let outcome = run_downs(&transaction, steps, &modules).await;
            transaction.rollback().await?;
            outcome.map_err(explain_timeout)?
        }
    };
    // Đếm trên dữ liệu thật: bản sao / transaction đã bỏ, database còn nguyên.
    let mut lost = Vec::new();
    for (table, columns) in &before {
        match after.get(table) {
            None => {
                let rows = count(database.fresh_connection(), backend, table, None).await?;
                lost.push(LostData { table: table.clone(), column: None, rows, dropped: true });
            }
            Some(remaining) => {
                for (column, default) in columns {
                    if remaining.contains_key(column) {
                        continue;
                    }
                    let rows = count(
                        database.fresh_connection(),
                        backend,
                        table,
                        Some((column, default.as_deref())),
                    )
                    .await?;
                    if rows > 0 {
                        lost.push(LostData {
                            table: table.clone(),
                            column: Some(column.clone()),
                            rows,
                            dropped: false,
                        });
                    }
                }
            }
        }
    }
    for (table, rows) in shrunk {
        if after.contains_key(&table) {
            lost.push(LostData { table, column: None, rows, dropped: false });
        }
    }
    Ok((lost, unmeasured))
}

// Có `down` nào phải chạy với foreign key tắt không (SQLite).
fn rebuilds_a_table(steps: &[(&ModuleMigrations, Entry)]) -> bool {
    steps.iter().any(|(set, entry)| {
        let mut plan = Plan::new(DatabaseBackend::Sqlite);
        entry.plan(&mut plan, set.module, Direction::Down);
        plan.needs_foreign_keys_off()
    })
}

type Measured = (Shape, Shape, Vec<(String, u64)>, Vec<RollbackStep>);

async fn on_sqlite_copy(
    database: &Database,
    steps: &[(&ModuleMigrations, Entry)],
    modules: &[&str],
) -> Result<Measured, DbErr> {
    let copy = PrivateCopy::create(database).await?;
    let quoted = copy.file.display().to_string().replace('\'', "''");
    database.write().execute_unprepared(&format!("VACUUM INTO '{quoted}'")).await?;
    copy.restrict()?;
    // Mở theo đường dẫn, không qua URL (URL giải mã `%xx` trong tên thư mục). Bản sao bỏ đi nên không cần chờ ghi đĩa.
    let options = SqliteConnectOptions::new()
        .filename(&copy.file)
        .foreign_keys(true)
        .synchronous(SqliteSynchronous::Off);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .map_err(|error| DbErr::Conn(RuntimeErr::SqlxError(error.into())))?;
    let connection = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
    // Không bọc một transaction quanh cả lượt: mỗi `down` tự commit vào bản sao, để giữa hai bước còn đổi được
    // `PRAGMA foreign_keys`.
    let outcome = run_downs(&connection, steps, modules).await;
    let closed = connection.close().await;
    // `copy` bị drop ở đây (và cả khi `?` trả lỗi sớm, panic hay future bị huỷ): thư mục bản sao bị xoá.
    drop(copy);
    let measured = outcome?;
    closed?;
    Ok(measured)
}

// Thư mục riêng (0700) cạnh file database — cùng ổ, cùng ranh giới tin cậy với database — chứa bản sao (0600).
// Bản sao có toàn bộ dữ liệu (hash mật khẩu, dữ liệu cá nhân): `Drop` xoá cả thư mục, kể cả file phụ `-journal`,
// `-wal`, `-shm`, dù đo xong hay hỏng giữa chừng.
struct PrivateCopy {
    directory: std::path::PathBuf,
    file: std::path::PathBuf,
}

impl PrivateCopy {
    async fn create(database: &Database) -> Result<Self, DbErr> {
        let row = database
            .read()
            .query_one_raw(crate::database::statement(
                DbBackend::Sqlite,
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
            ))
            .await?;
        let main: String = match row {
            Some(row) => row.try_get_by_index(0)?,
            None => String::new(),
        };
        // Database trong bộ nhớ (không có file): thư mục tạm của hệ thống.
        let parent = std::path::Path::new(&main)
            .parent()
            .filter(|parent| !main.is_empty() && !parent.as_os_str().is_empty())
            .map_or_else(std::env::temp_dir, std::path::Path::to_path_buf);
        let directory = parent.join(format!(".autoxide-rollback-{}", uuid::Uuid::now_v7()));
        crate::backup::private_dir(&directory).map_err(|error| {
            DbErr::Custom(format!(
                "cannot create `{}` for the dry run copy: {error}",
                directory.display()
            ))
        })?;
        let file = directory.join("copy.sqlite");
        Ok(PrivateCopy { directory, file })
    }

    // Chỉ chủ đọc được bản sao.
    fn restrict(&self) -> Result<(), DbErr> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o600)).map_err(
                |error| DbErr::Custom(format!("cannot protect the dry run copy: {error}")),
            )?;
        }
        Ok(())
    }
}

impl Drop for PrivateCopy {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.directory)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(directory = %self.directory.display(), error = %error, "cannot delete the dry run copy");
        }
    }
}

// Chạy các `down` schema trên `connection` (transaction sẽ huỷ trên database thật, hay kết nối duy nhất tới bản sao):
// shape trước, shape sau, và số dòng mất của bảng thuộc các module bị lùi mà còn tồn tại sau đó.
async fn run_downs<C: ConnectionTrait + TransactionTrait>(
    connection: &C,
    steps: &[(&ModuleMigrations, Entry)],
    modules: &[&str],
) -> Result<Measured, DbErr> {
    let backend = connection.get_database_backend();
    let before = shape(connection).await?;
    let owned: Vec<String> = before
        .keys()
        // Bảng lịch sử `<module>_migrations` luôn mất dòng của migration bị gỡ: đó không phải dữ liệu.
        .filter(|table| {
            modules.iter().any(|module| {
                table.starts_with(&format!("{module}_"))
                    && **table != format!("{module}_migrations")
            })
        })
        .cloned()
        .collect();
    let mut counts = Vec::new();
    for table in &owned {
        counts.push((table.clone(), count(connection, backend, table, None).await?));
    }
    let oids_before = oids(connection).await?;
    // Chạy thử không chạy data upgrade. `down` của ĐÚNG migration mà một data upgrade bị bỏ qua chạy ngay sau
    // (`DataUpgrade::after`) có thể dựa vào việc upgrade đó đã lùi (vd migration thu cột về độ dài cũ sau khi upgrade
    // giải mã secret). Hỏng ở đó VÌ DỮ LIỆU (giá trị quá dài, trùng khoá…, không phải
    // bảng / cột không có) thì bước đó và mọi bước cũ hơn của module (schema đã sai từ đó) là "không đo được": lệnh
    // rollback đòi `--accept-data-loss` cho chúng (chưa biết mất gì, có thể dừng giữa chừng). Mọi lỗi khác vẫn từ chối.
    let mut skipped_after: Vec<(&str, &str)> = Vec::new();
    let mut blocked: Vec<&str> = Vec::new();
    let mut unmeasured = Vec::new();
    let skip = |set: &ModuleMigrations, entry: &Entry, unmeasured: &mut Vec<RollbackStep>| {
        unmeasured.push(RollbackStep {
            module: set.module,
            name: entry.name().to_owned(),
            upgrade: matches!(entry, Entry::Upgrade(_)),
        });
    };
    for (set, entry) in steps {
        if blocked.contains(&set.module) {
            skip(set, entry, &mut unmeasured);
            continue;
        }
        if let Entry::Upgrade(upgrade) = entry {
            skipped_after.push((set.module, upgrade.after()));
            continue;
        }
        let mut plan = Plan::new(crate::db::backend_of(backend));
        entry.plan(&mut plan, set.module, Direction::Down);
        if backend == DbBackend::Sqlite {
            // Như lượt lùi thật: foreign key chỉ tắt cho bước dựng lại bảng. Trong transaction câu này không có tác
            // dụng, và ở đó không có bước nào cần tắt (`rebuilds_a_table`).
            let state = if plan.needs_foreign_keys_off() { "OFF" } else { "ON" };
            connection.execute_unprepared(&format!("PRAGMA foreign_keys = {state}")).await?;
        }
        let nested = connection.begin().await?;
        let outcome = async {
            plan.run(&nested).await?;
            history::forget(&nested, &set.history_table(), entry.name()).await?;
            Ok::<(), Error>(())
        }
        .await;
        match outcome {
            Ok(()) => nested.commit().await?,
            Err(error)
                if skipped_after.contains(&(set.module, entry.name())) && about_data(&error) =>
            {
                nested.rollback().await?;
                tracing::info!(
                    module = set.module,
                    migration = entry.name(),
                    %error,
                    "rollback dry run: this revert needs a data upgrade reverted first; not measured"
                );
                blocked.push(set.module);
                skip(set, entry, &mut unmeasured);
            }
            // `DbErr` gốc nếu lỗi do database (bước dữ liệu giữ nó làm nguyên nhân), không thì mô tả bằng chữ.
            Err(error) => {
                return Err(match database_error(&error) {
                    Some(db) => db.clone(),
                    None => DbErr::Custom(error.to_string()),
                });
            }
        }
    }
    let after = shape(connection).await?;
    // Postgres: chỉ đếm lại bảng mà transaction này đã xoá dòng (`n_tup_del`) hay đã bỏ rồi tạo lại (oid đổi) — không
    // `COUNT(*)` mọi bảng trong lúc giữ ACCESS EXCLUSIVE. SQLite (bản sao, hay máy chủ đã dừng): đếm lại hết.
    let touched = touched(connection, &oids_before).await?;
    let mut shrunk = Vec::new();
    for (table, rows) in counts {
        let recount = touched.as_ref().is_none_or(|touched| touched.contains(&table));
        if after.contains_key(&table) && recount {
            let left = count(connection, backend, &table, None).await?;
            if left < rows {
                shrunk.push((table, rows - left));
            }
        }
    }
    Ok((before, after, shrunk, unmeasured))
}

fn explain_timeout(error: DbErr) -> DbErr {
    let text = error.to_string();
    if text.contains("lock timeout") {
        DbErr::Custom(format!(
            "{text}: the dry run waited too long for a table the servers are using; run it when the load is low, \
             after stopping the servers, or with a longer `--lock-timeout-seconds`"
        ))
    } else if text.contains("statement timeout") {
        DbErr::Custom(format!(
            "{text}: one statement of the dry run ran too long; run it with a longer `--statement-timeout-seconds`"
        ))
    } else {
        error
    }
}

// Postgres: oid của từng bảng trong schema hiện tại (bảng bỏ rồi tạo lại có oid mới). SQLite: không cần, rỗng.
async fn oids<C: ConnectionTrait>(connection: &C) -> Result<BTreeMap<String, i64>, DbErr> {
    let backend = connection.get_database_backend();
    if backend == DbBackend::Sqlite {
        return Ok(BTreeMap::new());
    }
    let sql = "SELECT c.relname::text, c.oid::bigint FROM pg_class c \
               WHERE c.relkind = 'r' AND c.relnamespace = current_schema()::regnamespace";
    let rows = connection.query_all_raw(crate::database::statement(backend, sql, [])).await?;
    let mut found = BTreeMap::new();
    for row in rows {
        found.insert(row.try_get_by_index::<String>(0)?, row.try_get_by_index::<i64>(1)?);
    }
    Ok(found)
}

// Postgres: bảng mà transaction này đã xoá dòng (thống kê riêng của transaction) hay có oid khác trước. SQLite: `None`
// (đếm lại mọi bảng — bản sao hay database của máy chủ đã dừng, không ai khác ghi).
async fn touched<C: ConnectionTrait>(
    connection: &C,
    oids_before: &BTreeMap<String, i64>,
) -> Result<Option<Vec<String>>, DbErr> {
    let backend = connection.get_database_backend();
    if backend == DbBackend::Sqlite {
        return Ok(None);
    }
    let sql = "SELECT relname::text FROM pg_stat_xact_user_tables \
               WHERE schemaname = current_schema() AND n_tup_del > 0";
    let mut touched: Vec<String> = connection
        .query_all_raw(crate::database::statement(backend, sql, []))
        .await?
        .iter()
        .map(|row| row.try_get_by_index::<String>(0))
        .collect::<Result<_, _>>()?;
    for (table, oid) in oids(connection).await? {
        if oids_before.get(&table).is_some_and(|before| *before != oid) {
            touched.push(table);
        }
    }
    Ok(Some(touched))
}

/// Tables, their columns and the default of each column.
async fn shape<C: ConnectionTrait>(connection: &C) -> Result<Shape, DbErr> {
    let backend = connection.get_database_backend();
    let sql = match backend {
        DbBackend::Sqlite => {
            // Chỉ mục "chứa" (bảng ảo FTS5 `<bảng>_<cột>_text` của `search::text_index`) dựng từ bảng khác: bỏ đi không
            // mất dữ liệu. Bảng phụ của mọi bảng ảo được tính qua bảng ảo của nó, không tính riêng.
            // Bỏ đúng tên `<bảng>_<cột>_text` của một bảng và cột có thật (`search::text_index_tables_sql`), không theo đuôi tên.
            format!(
                "SELECT m.name, p.name, p.dflt_value FROM sqlite_master m, pragma_table_info(m.name) p \
                 WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' AND m.name NOT IN \
                 (SELECT name FROM pragma_table_list WHERE (type = 'virtual' AND name IN ({})) \
                 OR type = 'shadow')",
                crate::search::text_index_tables_sql()
            )
        }
        _ => {
            "SELECT table_name::text, column_name::text, column_default::text FROM information_schema.columns \
             WHERE table_schema = current_schema()"
            .to_owned()
        }
    };
    let rows = connection.query_all_raw(crate::database::statement(backend, sql, [])).await?;
    let mut shape = Shape::new();
    for row in rows {
        let table: String = row.try_get_by_index(0)?;
        let column: String = row.try_get_by_index(1)?;
        let default: Option<String> = row.try_get_by_index(2)?;
        shape.entry(table).or_default().insert(column, default);
    }
    Ok(shape)
}

/// Rows of `table`; with a column, its values that are neither NULL nor the column's default. Names come from the
/// database catalog and are checked to be plain identifiers; the default is the catalog's own expression for this
/// database.
async fn count<C: ConnectionTrait>(
    connection: &C,
    backend: DbBackend,
    table: &str,
    column: Option<(&str, Option<&str>)>,
) -> Result<u64, DbErr> {
    let plain = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !plain(table) || !column.is_none_or(|(name, _)| plain(name)) {
        return Err(DbErr::Custom(format!("unexpected table or column name `{table}`")));
    }
    let sql = match column {
        None => format!("SELECT COUNT(*) FROM \"{table}\""),
        Some((column, None)) => format!("SELECT COUNT(\"{column}\") FROM \"{table}\""),
        // Mặc định gọi hàm volatile (`nextval(...)`, thời điểm hiện tại…) cho mỗi lần đọc một giá trị mới: so `<>` vô
        // nghĩa, mọi giá trị khác NULL tính là dữ liệu.
        Some((column, Some(default))) if is_volatile(default) => {
            format!("SELECT COUNT(\"{column}\") FROM \"{table}\"")
        }
        Some((column, Some(default))) => {
            format!(
                "SELECT COUNT(*) FROM \"{table}\" WHERE \"{column}\" IS NOT NULL AND \"{column}\" <> ({default})"
            )
        }
    };
    let row = connection.query_one_raw(crate::database::statement(backend, sql, [])).await?;
    let rows: i64 = match row {
        Some(row) => row.try_get_by_index(0)?,
        None => 0,
    };
    Ok(u64::try_from(rows).unwrap_or(0))
}

// Biểu thức mặc định gọi hàm cho giá trị mới mỗi lần (sequence, thời điểm, số ngẫu nhiên).
fn is_volatile(default: &str) -> bool {
    let lower = default.to_ascii_lowercase();
    ["nextval(", "now(", "current_timestamp", "random(", "gen_random_uuid(", "clock_timestamp("]
        .iter()
        .any(|call| lower.contains(call))
}

// Lỗi của database nằm dưới `error` (một bước dữ liệu bọc nó làm nguyên nhân, `Error::from` cũng vậy).
fn database_error(error: &Error) -> Option<&DbErr> {
    let mut source = std::error::Error::source(error);
    while let Some(current) = source {
        if let Some(db) = current.downcast_ref::<DbErr>() {
            return Some(db);
        }
        source = current.source();
    }
    None
}

// Lỗi do DỮ LIỆU (không phải do schema): Postgres SQLSTATE lớp 22 (data exception: giá trị quá dài, sai kiểu) và 23 (vi
// phạm ràng buộc: trùng khoá, NOT NULL, CHECK); SQLite nhóm `SQLITE_CONSTRAINT` (19, kể cả mã mở rộng: mã % 256 = 19).
fn about_data(error: &Error) -> bool {
    let Some(code) = database_error(error).and_then(crate::database::database_code) else {
        return false;
    };
    if code.starts_with("22") || code.starts_with("23") {
        return code.len() == 5;
    }
    code.parse::<u32>().is_ok_and(|number| number % 256 == 19)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bảng của module có tên kết thúc `_text` (kể cả bảng ảo trên SQLite) vẫn được tính vào hình dạng schema, nên
    // mất dữ liệu của nó vẫn được báo: chỉ bỏ đúng chỉ mục "chứa" của kernel, không bỏ theo mẫu tên.
    #[tokio::test]
    async fn bang_ten_ket_thuc_text_van_duoc_tinh_mat_du_lieu() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
            let backend = database.write().get_database_backend();
            let notes = match backend {
                DbBackend::Sqlite => "CREATE VIRTUAL TABLE tmod_notes_text USING fts5(body)",
                _ => "CREATE TABLE tmod_notes_text (body TEXT)",
            };
            database
                .write()
                .execute_raw(crate::database::statement(backend, notes, []))
                .await
                .unwrap();
            let shape = shape(database.write()).await.unwrap();
            assert!(
                shape.contains_key("tmod_notes_text"),
                "{:?}",
                shape.keys().collect::<Vec<_>>()
            );
        })
        .await
        .unwrap();
    }
}
