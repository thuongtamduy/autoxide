//! Rebuilding a table under its own name ([`Rebuild`], `Plan::rebuild_table`): for a change `ALTER TABLE` cannot make
//! on SQLite (type or nullability of a column, primary key, constraints). Rows of other tables that reference the
//! rebuilt table keep their rows and values on both databases.
//
// Vì sao cần một bước riêng: SQLite đang bật foreign key thì `DROP TABLE` bảng cha chạy một `DELETE` ngầm — bảng con
// `CASCADE` mất dòng, `SET NULL` mất liên kết — và trong transaction thì `PRAGMA foreign_keys` không có tác dụng. Vì thế
// migrator chạy migration có bước này trên một kết nối riêng mở sẵn với foreign key TẮT
// (`Database::without_foreign_keys`): kết nối ghi chung không bao giờ bị tắt, nên không nhánh nào (lỗi, panic, future bị
// huỷ) phải nhớ bật lại. Trước khi commit, `check_foreign_keys` soát mọi foreign key của database.
//
// Hai database, hai thứ tự (cùng kết quả: bảng mới đúng tên, index và trigger cũ còn nguyên):
// - SQLite: tạo bảng mới tên tạm → chép → bỏ bảng cũ → đổi tên bảng mới. Không đổi tên bảng cũ trước: SQLite sửa theo
//   mọi `REFERENCES` của bảng con sang tên tạm.
// - Postgres: gỡ foreign key của bảng con → đổi tên bảng cũ → tạo bảng mới ĐÚNG tên (khoá chính, ràng buộc nhận tên như
//   bản cài mới; foreign key tự trỏ vào chính nó đúng bảng) → chép → bỏ bảng cũ → gắn lại foreign key của bảng con,
//   Postgres kiểm từng dòng lúc gắn.

use sea_orm::sea_query::Alias;
use sea_orm::{ConnectionTrait, DbErr, QueryResult, TryGetableMany};

use super::plan::Table;
use crate::config::DatabaseBackend;
use crate::database::statement;
use crate::error::Error;

/// Name of the table that exists only while a table is rebuilt.
const ASIDE: &str = "autoxide_rebuild";

/// The new shape of an existing table, for [`Plan::rebuild_table`](super::Plan::rebuild_table):
/// `Rebuild::to(Table::new("notes_note").column(…)…)` declares every column and constraint the table has afterwards,
/// under its current name.
///
/// Columns with the same name in both shapes are copied as they are. A column of the old table that the new shape
/// leaves out must be listed with [`drop_column`](Self::drop_column), else the migration fails with
/// `kernel.migration_rebuild_columns` and changes nothing.
#[derive(Debug, Clone)]
#[must_use = "a rebuild does nothing until it is passed to `Plan::rebuild_table`"]
pub struct Rebuild {
    table: Table,
    dropped: Vec<String>,
}

impl Rebuild {
    /// Rebuilds the table `table` names into the shape it declares.
    pub fn to(table: Table) -> Self {
        Rebuild { table, dropped: Vec::new() }
    }

    /// Lets the rebuild lose the column `name` of the old table, with its values.
    pub fn drop_column(mut self, name: impl AsRef<str>) -> Self {
        self.dropped.push(name.as_ref().to_owned());
        self
    }

    /// Runs the rebuild on `connection`, a transaction (on SQLite: one with foreign keys off).
    pub(super) async fn run<C: ConnectionTrait>(
        &self,
        connection: &C,
        backend: DatabaseBackend,
    ) -> Result<(), Error> {
        match backend {
            DatabaseBackend::Sqlite => self.on_sqlite(connection).await,
            DatabaseBackend::Postgres => self.on_postgres(connection).await,
        }
    }

    async fn on_sqlite<C: ConnectionTrait>(&self, connection: &C) -> Result<(), Error> {
        let name = self.table.name();
        let table = quoted(name);
        let aside = quoted(ASIDE);
        let old = texts(
            connection,
            "SELECT name FROM pragma_table_xinfo(?) WHERE hidden <> 1 ORDER BY cid",
            name,
        )
        .await?;
        let columns = self.copied(&old)?;
        // `sql` NULL: index SQLite tự tạo cho khoá chính / UNIQUE, bảng mới tự có.
        let attached = |kind: &str| {
            format!(
                "SELECT sql FROM sqlite_schema WHERE tbl_name = ? AND type = '{kind}' AND sql IS NOT NULL \
                 ORDER BY rowid"
            )
        };
        let indexes = texts(connection, &attached("index"), name).await?;
        let triggers = texts(connection, &attached("trigger"), name).await?;
        // Giữ cả `rowid`: chỉ mục "chứa" (FTS5, `search::text_index`) trỏ vào dòng theo `rowid`. Bảng `WITHOUT ROWID`
        // không có nó.
        let without_rowid = !texts(
            connection,
            "SELECT name FROM pragma_table_list WHERE schema = 'main' AND name = ? AND wr = 1",
            name,
        )
        .await?
        .is_empty();
        let copied = if without_rowid { columns } else { format!("rowid, {columns}") };

        let mut create = self.table.statement().clone();
        create.table(Alias::new(ASIDE));
        connection.execute(&create).await?;
        run(connection, format!("INSERT INTO {aside} ({copied}) SELECT {copied} FROM {table}"))
            .await?;
        run(connection, format!("DROP TABLE {table}")).await?;
        // `legacy_alter_table`: chỉ đổi tên bảng, không dò cả schema — view hay trigger của bảng khác nhắc bảng này
        // (đang vắng mặt giữa hai câu) sẽ làm câu đổi tên hỏng.
        run(connection, "PRAGMA legacy_alter_table = ON".to_owned()).await?;
        run(connection, format!("ALTER TABLE {aside} RENAME TO {table}")).await?;
        run(connection, "PRAGMA legacy_alter_table = OFF".to_owned()).await?;
        let watched = !triggers.is_empty();
        for sql in indexes.into_iter().chain(triggers) {
            run(connection, sql).await?;
        }
        if watched {
            // SQLite không kiểm thân trigger lúc tạo: trigger nhắc cột đã bỏ sẽ làm mọi câu ghi sau này hỏng.
            // `EXPLAIN` biên dịch câu ghi cùng trigger mà không chạy, nên lỗi lộ ra ngay ở đây.
            run(connection, format!("EXPLAIN INSERT INTO {table} DEFAULT VALUES")).await?;
            run(connection, format!("EXPLAIN DELETE FROM {table}")).await?;
        }
        Ok(())
    }

    async fn on_postgres<C: ConnectionTrait>(&self, connection: &C) -> Result<(), Error> {
        let table = quoted(self.table.name());
        let aside = quoted(ASIDE);
        let old = texts(
            connection,
            "SELECT attname::text FROM pg_attribute \
             WHERE attrelid = to_regclass($1) AND attnum > 0 AND NOT attisdropped ORDER BY attnum",
            &table,
        )
        .await?;
        let columns = self.copied(&old)?;
        // Khoá mạnh nhất ngay từ đầu: nâng khoá giữa chừng thì dễ deadlock với transaction đang ghi bảng.
        run(connection, format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await?;
        // Đọc định nghĩa TRƯỚC khi đổi tên: chúng nhắc tên bảng.
        let incoming = rows::<(String, String, String), C>(
            connection,
            "SELECT conrelid::regclass::text, quote_ident(conname), pg_get_constraintdef(oid) \
             FROM pg_constraint WHERE contype = 'f' AND confrelid = to_regclass($1) \
             AND conrelid <> confrelid AND conparentid = 0 ORDER BY oid",
            &table,
        )
        .await?;
        let constraints = texts(
            connection,
            "SELECT quote_ident(conname) FROM pg_constraint \
             WHERE conrelid = to_regclass($1) AND contype <> 't' ORDER BY oid",
            &table,
        )
        .await?;
        // Index của khoá chính / UNIQUE đi theo ràng buộc, bảng mới tự tạo; index còn lại tạo lại theo định nghĩa.
        let indexes = rows::<(String, String), C>(
            connection,
            "SELECT i.indexrelid::regclass::text, pg_get_indexdef(i.indexrelid) FROM pg_index i \
             WHERE i.indrelid = to_regclass($1) \
             AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conrelid = i.indrelid \
             AND c.conindid = i.indexrelid AND c.contype IN ('p', 'u', 'x')) ORDER BY i.indexrelid",
            &table,
        )
        .await?;
        let triggers = texts(
            connection,
            "SELECT pg_get_triggerdef(oid) FROM pg_trigger \
             WHERE tgrelid = to_regclass($1) AND NOT tgisinternal ORDER BY oid",
            &table,
        )
        .await?;

        for (child, constraint, _) in &incoming {
            run(connection, format!("ALTER TABLE {child} DROP CONSTRAINT {constraint}")).await?;
        }
        // Tên index là duy nhất trong cả schema, tên ràng buộc tự sinh cũng tránh tên đã có: nhường tên cho bảng mới, để
        // nó mang đúng tên như ở bản cài mới. Đổi tên ràng buộc thì index của nó đổi theo.
        let renames = constraints
            .iter()
            .map(|name| format!("ALTER TABLE {table} RENAME CONSTRAINT {name} TO"))
            .chain(indexes.iter().map(|(name, _)| format!("ALTER INDEX {name} RENAME TO")));
        for (number, rename) in renames.enumerate() {
            run(connection, format!("{rename} \"{ASIDE}_{number}\"")).await?;
        }
        run(connection, format!("ALTER TABLE {table} RENAME TO {aside}")).await?;
        connection.execute(self.table.statement()).await?;
        run(connection, format!("INSERT INTO {table} ({columns}) SELECT {columns} FROM {aside}"))
            .await?;
        run(connection, format!("DROP TABLE {aside}")).await?;
        for sql in indexes.into_iter().map(|(_, definition)| definition).chain(triggers) {
            run(connection, sql).await?;
        }
        for (child, constraint, definition) in incoming {
            run(
                connection,
                format!("ALTER TABLE {child} ADD CONSTRAINT {constraint} {definition}"),
            )
            .await?;
        }
        Ok(())
    }

    /// The columns to copy (those of `old` the new shape keeps), quoted and separated by commas; an error when the
    /// table does not exist or a column would be lost without being listed.
    fn copied(&self, old: &[String]) -> Result<String, Error> {
        let table = self.table.name();
        if old.is_empty() {
            return Err(Error::bad_request(
                "kernel.migration_rebuild_missing",
                "`Plan::rebuild_table` cannot rebuild table `{table}`: it does not exist; create it with \
                 `Plan::create_table`",
            )
            .with_param("table", table));
        }
        let new: Vec<String> =
            self.table.statement().get_columns().iter().map(|c| c.get_column_name()).collect();
        let lost: Vec<&str> = old
            .iter()
            .filter(|column| !new.contains(column) && !self.dropped.contains(column))
            .map(String::as_str)
            .collect();
        if !lost.is_empty() {
            return Err(Error::bad_request(
                "kernel.migration_rebuild_columns",
                "rebuilding table `{table}` would lose column(s) {columns}: declare them in the new shape, or \
                 list each with `Rebuild::drop_column` to delete its values",
            )
            .with_param("table", table)
            .with_param("columns", lost.join(", ")));
        }
        let kept: Vec<String> =
            old.iter().filter(|column| new.contains(column)).map(|column| quoted(column)).collect();
        Ok(kept.join(", "))
    }
}

/// SQLite, before a rebuild: fails when foreign keys are on, where dropping the old table would delete the rows that
/// reference it. The migrator always runs a rebuild with foreign keys off; this stops any other caller.
pub(super) async fn require_foreign_keys_off<C: ConnectionTrait>(
    connection: &C,
) -> Result<(), Error> {
    let on: Vec<(i32,)> = rows_of(connection, "PRAGMA foreign_keys", Vec::new()).await?;
    if matches!(on.as_slice(), [(0,)]) {
        return Ok(());
    }
    Err(Error::internal(
        "a table rebuild must run with SQLite foreign keys off (run it through the migrator)",
    ))
}

/// SQLite, after the steps of a migration that ran with foreign keys off: fails when any row of the database references
/// a row that does not exist, so the transaction rolls back.
pub(super) async fn check_foreign_keys<C: ConnectionTrait>(connection: &C) -> Result<(), Error> {
    let broken: Vec<(String, String, i64)> = rows_of(
        connection,
        "SELECT \"table\", \"parent\", COUNT(*) FROM pragma_foreign_key_check GROUP BY 1, 2 ORDER BY 1, 2",
        Vec::new(),
    )
    .await?;
    let Some((table, parent, count)) = broken.into_iter().next() else { return Ok(()) };
    Err(Error::conflict(
        "kernel.migration_foreign_keys",
        "the migration rebuilds a table, so SQLite foreign keys are off while it runs, and it leaves {count} \
         row(s) of `{table}` referencing rows of `{parent}` that do not exist; nothing was changed: delete or \
         update those rows in an earlier migration",
    )
    .with_param("table", table)
    .with_param("parent", parent)
    .with_param("count", count))
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

async fn run<C: ConnectionTrait>(connection: &C, sql: String) -> Result<(), DbErr> {
    connection.execute_unprepared(&sql).await.map(drop)
}

/// The first column of the rows of `sql`, whose one parameter is `name`.
async fn texts<C: ConnectionTrait>(
    connection: &C,
    sql: &str,
    name: &str,
) -> Result<Vec<String>, DbErr> {
    let found: Vec<(String,)> = rows(connection, sql, name).await?;
    Ok(found.into_iter().map(|(text,)| text).collect())
}

async fn rows<T: TryGetableMany, C: ConnectionTrait>(
    connection: &C,
    sql: &str,
    name: &str,
) -> Result<Vec<T>, DbErr> {
    rows_of(connection, sql, vec![name.into()]).await
}

async fn rows_of<T: TryGetableMany, C: ConnectionTrait>(
    connection: &C,
    sql: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Vec<T>, DbErr> {
    let query = statement(connection.get_database_backend(), sql, values);
    connection.query_all_raw(query).await?.iter().map(QueryResult::try_get_many_by_index).collect()
}
