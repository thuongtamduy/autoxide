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
//   Postgres kiểm từng dòng lúc gắn. Transaction phải là READ COMMITTED (migrator đặt): ở mức cao hơn, câu chép đọc ảnh
//   dữ liệu chụp TRƯỚC lúc chờ khoá, bỏ sót dòng vừa được commit trong lúc chờ.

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
                "SELECT sql FROM sqlite_schema WHERE tbl_name = ? COLLATE NOCASE AND type = '{kind}' \
                 AND sql IS NOT NULL ORDER BY rowid"
            )
        };
        let indexes = texts(connection, &attached("index"), name).await?;
        let triggers = texts(connection, &attached("trigger"), name).await?;
        // Giữ cả `rowid`: chỉ mục "chứa" (FTS5, `search::text_index`) trỏ vào dòng theo `rowid`. Bảng `WITHOUT ROWID`
        // không có nó.
        let without_rowid = !texts(
            connection,
            "SELECT name FROM pragma_table_list WHERE schema = 'main' AND name = ? COLLATE NOCASE AND wr = 1",
            name,
        )
        .await?
        .is_empty();
        self.refuse_used_on_sqlite(connection, &old).await?;
        let sequence = sqlite_sequence(connection, name).await?;

        let mut create = self.table.statement().clone();
        create.table(Alias::new(ASIDE));
        connection.execute(&create).await?;
        // Cột tính (`GENERATED`) ở dạng mới: database tự tính, không chép vào được.
        let generated = texts(
            connection,
            "SELECT name FROM pragma_table_xinfo(?) WHERE hidden IN (2, 3)",
            ASIDE,
        )
        .await?;
        let columns = joined(&columns, &generated);
        let copied = if without_rowid { columns } else { format!("rowid, {columns}") };
        run(connection, format!("INSERT INTO {aside} ({copied}) SELECT {copied} FROM {table}"))
            .await?;
        run(connection, format!("DROP TABLE {table}")).await?;
        // `legacy_alter_table`: chỉ đổi tên bảng, không dò cả schema — view hay trigger của bảng khác nhắc bảng này
        // (đang vắng mặt giữa hai câu) sẽ làm câu đổi tên hỏng.
        run(connection, "PRAGMA legacy_alter_table = ON".to_owned()).await?;
        run(connection, format!("ALTER TABLE {aside} RENAME TO {table}")).await?;
        run(connection, "PRAGMA legacy_alter_table = OFF".to_owned()).await?;
        for sql in indexes.into_iter().chain(triggers) {
            run(connection, sql).await?;
        }
        if let Some(last) = sequence {
            restore_sqlite_sequence(connection, name, last).await?;
        }
        Ok(())
    }

    /// Fails when an index, trigger, view or foreign key still uses a column the rebuild drops (`old`: the columns the
    /// table has now).
    // Tự SQLite chỉ ra chỗ dùng: đổi tên cột thì nó sửa tên trong MỌI câu của schema nhắc cột đó; câu nào mang tên tạm là
    // câu còn dùng cột. Không tạo lại rồi chờ lỗi: SQLite coi `"deleted_at"` không còn tồn tại là một chuỗi hằng, nên
    // index `WHERE "deleted_at" IS NULL` tạo lại được mà rỗng (mất ràng buộc unique), và không kiểm thân trigger.
    // Tên tạm không sót lại: có chỗ dùng thì cả transaction bị huỷ, không thì bảng cũ sắp bị bỏ.
    async fn refuse_used_on_sqlite<C: ConnectionTrait>(
        &self,
        connection: &C,
        old: &[String],
    ) -> Result<(), Error> {
        let name = self.table.name();
        let lost = self.lost(old);
        if lost.is_empty() {
            return Ok(());
        }
        for (number, column) in lost.iter().enumerate() {
            let (table, column) = (quoted(name), quoted(column));
            let marked = format!("ALTER TABLE {table} RENAME COLUMN {column} TO {ASIDE}_{number}");
            run(connection, marked).await?;
        }
        let users = texts(
            connection,
            &format!(
                "SELECT type || ' ' || name FROM sqlite_schema WHERE sql LIKE '%{ASIDE}\\__%' ESCAPE '\\' \
                 AND NOT (type = 'table' AND name = ? COLLATE NOCASE) ORDER BY rowid"
            ),
            name,
        )
        .await?;
        self.refuse_used(&lost, &users)
    }

    /// Fails when `users` (indexes, triggers…) still use the columns `lost`.
    fn refuse_used(&self, lost: &[&str], users: &[String]) -> Result<(), Error> {
        if users.is_empty() {
            return Ok(());
        }
        Err(Error::bad_request(
            "kernel.migration_rebuild_used",
            "rebuilding table `{table}` drops column(s) {columns}, but these still use them: {users}; drop them \
             in an earlier step (`Plan::drop_index` for an index)",
        )
        .with_param("table", self.table.name())
        .with_param("columns", lost.join(", "))
        .with_param("users", users.join(", ")))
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
        self.refuse_lossy_on_postgres(connection, &table).await?;
        self.refuse_used_on_postgres(connection, &table, &old).await?;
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
        let triggers = rows::<(String, String, String), C>(
            connection,
            "SELECT quote_ident(tgname), pg_get_triggerdef(oid), tgenabled::text FROM pg_trigger \
             WHERE tgrelid = to_regclass($1) AND NOT tgisinternal ORDER BY oid",
            &table,
        )
        .await?;
        let sequences = sequences(connection, &table).await?;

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
        for (number, (_, sequence)) in sequences.iter().enumerate() {
            let aside = sequence_aside(number);
            run(connection, format!("ALTER SEQUENCE {sequence} RENAME TO {aside}")).await?;
        }
        run(connection, format!("ALTER TABLE {table} RENAME TO {aside}")).await?;
        connection.execute(self.table.statement()).await?;
        // Cột tính (`GENERATED … STORED`) ở dạng mới: database tự tính. `OVERRIDING SYSTEM VALUE`: cột `GENERATED ALWAYS
        // AS IDENTITY` nhận giá trị cũ thay vì đánh số lại.
        let generated = texts(
            connection,
            "SELECT attname::text FROM pg_attribute \
             WHERE attrelid = to_regclass($1) AND attnum > 0 AND attgenerated <> ''",
            &table,
        )
        .await?;
        let columns = joined(&columns, &generated);
        run(
            connection,
            format!(
                "INSERT INTO {table} ({columns}) OVERRIDING SYSTEM VALUE SELECT {columns} FROM {aside}"
            ),
        )
        .await?;
        restore_sequences(connection, &table, &sequences).await?;
        run(connection, format!("DROP TABLE {aside}")).await?;
        for (_, definition) in indexes {
            run(connection, definition).await?;
        }
        for (trigger, definition, enabled) in triggers {
            run(connection, definition).await?;
            // Trigger tạo mới luôn bật (`O`): trả lại trạng thái cũ.
            let state = match enabled.as_str() {
                "D" => "DISABLE",
                "R" => "ENABLE REPLICA",
                "A" => "ENABLE ALWAYS",
                _ => continue,
            };
            run(connection, format!("ALTER TABLE {table} {state} TRIGGER {trigger}")).await?;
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

    /// Fails when the table carries what a new table silently would not: row level security (the rows it hides would
    /// become visible) or a place in a partition or inheritance tree. Also when a view reads it: Postgres then refuses to
    /// drop the old table, with an error that names only the temporary one.
    async fn refuse_lossy_on_postgres<C: ConnectionTrait>(
        &self,
        connection: &C,
        table: &str,
    ) -> Result<(), Error> {
        let lossy = texts(
            connection,
            "SELECT 'row level security' FROM pg_class c WHERE c.oid = to_regclass($1) AND (c.relrowsecurity \
             OR EXISTS (SELECT 1 FROM pg_policy p WHERE p.polrelid = c.oid)) \
             UNION ALL SELECT 'partitioning or inheritance' FROM pg_class c WHERE c.oid = to_regclass($1) \
             AND (c.relkind <> 'r' OR EXISTS (SELECT 1 FROM pg_inherits i WHERE c.oid IN (i.inhrelid, i.inhparent))) \
             UNION ALL SELECT DISTINCT 'view ' || v.relname FROM pg_depend d \
             JOIN pg_rewrite r ON d.classid = 'pg_rewrite'::regclass AND r.oid = d.objid \
             JOIN pg_class v ON v.oid = r.ev_class AND v.relkind IN ('v', 'm') \
             WHERE d.refclassid = 'pg_class'::regclass AND d.refobjid = to_regclass($1)",
            table,
        )
        .await?;
        if lossy.is_empty() {
            return Ok(());
        }
        Err(Error::bad_request(
            "kernel.migration_rebuild_lossy",
            "rebuilding table `{table}` would lose its {features}: use `Plan::alter_table` for it on Postgres, or \
             remove them in an earlier step and add them back after the rebuild",
        )
        .with_param("table", self.table.name())
        .with_param("features", lossy.join(", ")))
    }

    /// Fails when an index, trigger or foreign key of another table still uses a column the rebuild drops (`old`: the
    /// columns the table has now).
    // Thân hàm trigger là chuỗi, Postgres không ghi nó dùng cột nào: không dò được (nêu trong tài liệu của
    // `Plan::rebuild_table`).
    async fn refuse_used_on_postgres<C: ConnectionTrait>(
        &self,
        connection: &C,
        table: &str,
        old: &[String],
    ) -> Result<(), Error> {
        let lost = self.lost(old);
        if lost.is_empty() {
            return Ok(());
        }
        let uses = rows::<(String, String), C>(
            connection,
            "SELECT DISTINCT a.attname::text, \
             COALESCE('index ' || i.relname, 'trigger ' || t.tgname) \
             FROM pg_depend d \
             JOIN pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid \
             LEFT JOIN pg_class i ON d.classid = 'pg_class'::regclass AND i.oid = d.objid AND i.relkind = 'i' \
             LEFT JOIN pg_trigger t ON d.classid = 'pg_trigger'::regclass AND t.oid = d.objid \
             AND NOT t.tgisinternal \
             WHERE d.refclassid = 'pg_class'::regclass AND d.refobjid = to_regclass($1) \
             AND COALESCE(i.oid, t.oid) IS NOT NULL \
             UNION SELECT a.attname::text, 'foreign key ' || c.conname || ' of ' || c.conrelid::regclass::text \
             FROM pg_constraint c JOIN pg_attribute a ON a.attrelid = c.confrelid AND a.attnum = ANY (c.confkey) \
             WHERE c.contype = 'f' AND c.conrelid <> c.confrelid AND c.confrelid = to_regclass($1) ORDER BY 2, 1",
            table,
        )
        .await?;
        let mut users: Vec<String> = uses
            .into_iter()
            .filter(|(column, _)| lost.contains(&column.as_str()))
            .map(|(_, user)| user)
            .collect();
        users.dedup();
        self.refuse_used(&lost, &users)
    }

    /// The columns of `old` the new shape leaves out.
    fn lost<'a>(&self, old: &'a [String]) -> Vec<&'a str> {
        let new = self.new_columns();
        old.iter().filter(|column| !new.contains(column)).map(String::as_str).collect()
    }

    fn new_columns(&self) -> Vec<String> {
        self.table.statement().get_columns().iter().map(|column| column.get_column_name()).collect()
    }

    /// The columns of `old` the new shape keeps; an error when the table does not exist or a column would be lost
    /// without being listed.
    fn copied(&self, old: &[String]) -> Result<Vec<String>, Error> {
        let table = self.table.name();
        if old.is_empty() {
            return Err(Error::bad_request(
                "kernel.migration_rebuild_missing",
                "`Plan::rebuild_table` cannot rebuild table `{table}`: it does not exist; create it with \
                 `Plan::create_table`",
            )
            .with_param("table", table));
        }
        let mut unlisted = self.lost(old);
        unlisted.retain(|column| !self.dropped.iter().any(|dropped| dropped == column));
        if !unlisted.is_empty() {
            return Err(Error::bad_request(
                "kernel.migration_rebuild_columns",
                "rebuilding table `{table}` would lose column(s) {columns}: declare them in the new shape, or \
                 list each with `Rebuild::drop_column` to delete its values",
            )
            .with_param("table", table)
            .with_param("columns", unlisted.join(", ")));
        }
        let new = self.new_columns();
        Ok(old.iter().filter(|column| new.contains(column)).cloned().collect())
    }
}

/// `columns` without those in `except`, quoted and separated by commas.
fn joined(columns: &[String], except: &[String]) -> String {
    let kept: Vec<String> = columns
        .iter()
        .filter(|column| !except.contains(column))
        .map(|column| quoted(column))
        .collect();
    kept.join(", ")
}

/// The last number SQLite gave out for `table` (`AUTOINCREMENT`), `None` when it does not number its rows.
async fn sqlite_sequence<C: ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Option<i64>, Error> {
    // Bảng `sqlite_sequence` chỉ có khi database đã có một bảng `AUTOINCREMENT`.
    let sequences =
        texts(connection, "SELECT name FROM sqlite_schema WHERE name = ?", "sqlite_sequence")
            .await?;
    if sequences.is_empty() {
        return Ok(None);
    }
    let sql = "SELECT seq FROM sqlite_sequence WHERE name = ? COLLATE NOCASE";
    let last = rows::<(i64,), C>(connection, sql, table).await?;
    Ok(last.first().map(|(last,)| *last))
}

/// Continues from `last`: a number given to a row deleted since is not given out again.
async fn restore_sqlite_sequence<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    last: i64,
) -> Result<(), Error> {
    let numbered = texts(
        connection,
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name = ? COLLATE NOCASE \
         AND sql LIKE '%AUTOINCREMENT%'",
        table,
    )
    .await?;
    // Tên như SQLite ghi: `sqlite_sequence` so tên phân biệt hoa thường.
    let Some(name) = numbered.first() else { return Ok(()) };
    let backend = connection.get_database_backend();
    let forget = "DELETE FROM sqlite_sequence WHERE name = ?";
    connection.execute_raw(statement(backend, forget, [name.as_str().into()])).await?;
    let restore = "INSERT INTO sqlite_sequence (name, seq) VALUES (?, ?)";
    let values = [name.as_str().into(), last.into()];
    connection.execute_raw(statement(backend, restore, values)).await?;
    Ok(())
}

/// Postgres: (column, its sequence) for each identity or serial column of `table`.
async fn sequences<C: ConnectionTrait>(
    connection: &C,
    table: &str,
) -> Result<Vec<(String, String)>, DbErr> {
    let sql = "SELECT attname::text, pg_get_serial_sequence($1, attname::text) FROM pg_attribute \
               WHERE attrelid = to_regclass($1) AND attnum > 0 AND NOT attisdropped \
               AND pg_get_serial_sequence($1, attname::text) IS NOT NULL ORDER BY attnum";
    rows(connection, sql, table).await
}

fn sequence_aside(number: usize) -> String {
    format!("\"{ASIDE}_sequence_{number}\"")
}

/// Postgres: each sequence of the new table continues where the old one of the same column stopped (`old`, renamed to
/// [`sequence_aside`]); a column numbered for the first time continues after its largest value.
async fn restore_sequences<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    old: &[(String, String)],
) -> Result<(), Error> {
    for (column, sequence) in sequences(connection, table).await? {
        let from = match old.iter().position(|(name, _)| *name == column) {
            Some(number) => format!("last_value, is_called) FROM {}", sequence_aside(number)),
            None => {
                let column = quoted(&column);
                format!("MAX({column}), true) FROM {table} HAVING MAX({column}) >= 1")
            }
        };
        let sql = format!("SELECT setval($1::text::regclass, {from}");
        rows::<(i64,), C>(connection, &sql, &sequence).await?;
    }
    Ok(())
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
        "after this migration {count} row(s) of `{table}` reference rows of `{parent}` that do not exist, so nothing \
         was changed. Either the rows were like that before (fix them in the database, then run it again), or the \
         migration deletes rows: it rebuilds a table, so SQLite foreign keys are off and a delete does not cascade",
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
