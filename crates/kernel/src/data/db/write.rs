//! Writes, on a write transaction only: `insert` (with `ON CONFLICT`), `update` (`set`, bounded `adjust`),
//! `delete`.

use std::marker::PhantomData;

use sea_orm::sea_query::{self, Alias, ExprTrait as _, OnConflict, Query, ReturningClause};
use sea_orm::{DbErr, SqlErr};

use super::handle::{AcceptedBy, Access, Handle, Tx, tenant_of_handle};
use super::record::{
    Assignment, Col, ColName, Cond, Expr, Record, Updated, foreign_sub, scope_error, table,
    tenant_filter,
};
use super::value::{Integer, Settable};
use crate::error::Error;

/// The error code of a unique violation: two rows with the same value of a unique index (including, on a
/// tenant handle, a row of another tenant — reported the same way, so the other tenant stays invisible).
pub const UNIQUE_VIOLATION: &str = "db.unique_violation";

/// Whether `error` is a unique violation of an `insert` / `update` (`UNIQUE_VIOLATION`); the service turns
/// it into its own code (`notes.title_taken`).
pub fn is_unique_violation(error: &Error) -> bool {
    error.code() == UNIQUE_VIOLATION
}

fn unique_violation() -> Error {
    // Mã viết thẳng (không qua hằng) để `cargo xtask check` thấy nó có bản dịch.
    Error::conflict("db.unique_violation", "A record with the same unique value already exists.")
}

// Lỗi của database khi ghi: vi phạm unique thành mã ổn định cho module; lỗi khác giữ nguyên (lỗi nội bộ).
pub(crate) fn write_error(error: DbErr) -> Error {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => unique_violation().with_source(error),
        _ => Error::from(error),
    }
}

/// Bounds for [`Update::adjust`]: the value AFTER the change stays within `[floor, ceiling]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bounds {
    /// Lowest value allowed after the change.
    pub floor: i64,
    /// Highest value allowed after the change.
    pub ceiling: i64,
}

impl Bounds {
    /// `[0, i64::MAX]`: never below zero (a stock, a balance).
    pub const NON_NEGATIVE: Bounds = Bounds { floor: 0, ceiling: i64::MAX };
    /// `[i64::MIN, i64::MAX]`: only the overflow guard.
    pub const ANY: Bounds = Bounds { floor: i64::MIN, ceiling: i64::MAX };

    /// `[floor, ceiling]`.
    pub const fn new(floor: i64, ceiling: i64) -> Self {
        Bounds { floor, ceiling }
    }
}

impl<A: Access> Tx<A> {
    /// `INSERT` one row. On a tenant handle, a row whose `tenant_id` is not the handle's tenant is refused
    /// before anything is sent.
    pub fn insert<R: Record>(&self, row: R) -> Insert<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        self.insert_many(std::iter::once(row))
    }

    /// `INSERT` several rows (an empty list does nothing). A long list is sent as several statements of at most
    /// 10 000 bound values each — one statement holding every row would exceed the limit of
    /// SQLite (32 766 values) or PostgreSQL (65 535) and fail on one database but not the other. The statements run
    /// in order on this transaction inside a savepoint: either every row is written or, on an error, none of them,
    /// and the transaction stays usable on both databases. The same holds for a tenant-guarded upsert
    /// ([`on_conflict_update`](Insert::on_conflict_update) on a tenant handle), even in one statement. A plain
    /// list that fits in one statement runs without a savepoint: on an error none of its rows is written, but on
    /// PostgreSQL the transaction is then aborted and only a rollback is accepted (SQLite keeps it usable). The
    /// count from [`exec`](Insert::exec) is the sum over the statements. Do not run two `exec` of one [`Tx`]
    /// concurrently (e.g. with `join!`): their savepoints share one name.
    pub fn insert_many<R: Record>(&self, rows: impl IntoIterator<Item = R>) -> Insert<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let tenant = tenant_of_handle::<Self, R>(self);
        let mut error = scope_error::<R>(&self.access);
        let mut values = Vec::new();
        for row in rows {
            if let (Some(tenant), Some(owner)) = (tenant, row.tenant_of())
                && owner != tenant
            {
                error.get_or_insert_with(|| {
                    Error::internal(format!(
                        "insert into `{}`: the row belongs to another tenant",
                        R::TABLE
                    ))
                });
            }
            values.push(row.values().into_iter().map(|value| value.0).collect());
        }
        Insert {
            tx: self,
            rows: values,
            conflict: None,
            update_target: None,
            error,
            tenant,
            guarded: false,
            _marker: PhantomData,
        }
    }

    /// `UPDATE` rows of `R` (filtered by tenant on a tenant handle); needs at least one `set`.
    pub fn update<R: Record>(&self) -> Update<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let mut statement = Query::update();
        statement.table(table::<R>());
        if let Some(tenant) = tenant_of_handle::<Self, R>(self) {
            statement.and_where(tenant_filter::<R>(tenant));
        }
        let error = scope_error::<R>(&self.access);
        Update {
            tx: self,
            statement,
            has_set: false,
            error,
            shown: super::trash::Shown::Live,
            _marker: PhantomData,
        }
    }

    /// `DELETE` rows of `R` (filtered by tenant on a tenant handle). On a table with a trash it removes every
    /// matching row for good, trashed or not: use [`trash`](Self::trash) to move rows to the trash.
    pub fn delete<R: Record>(&self) -> Delete<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let mut statement = Query::delete();
        statement.from_table(table::<R>());
        if let Some(tenant) = tenant_of_handle::<Self, R>(self) {
            statement.and_where(tenant_filter::<R>(tenant));
        }
        let error = scope_error::<R>(&self.access);
        Delete { tx: self, statement, error, _marker: PhantomData }
    }

    /// Moves the matching live rows of `R` to the trash: `deleted_at` = now, `deleted_by` = `by` (`None`: the system).
    /// Add the rows with `filter`, then `exec` or `returning`; a row already in the trash is not matched (0 rows).
    pub fn trash<R: super::trash::SoftDelete>(&self, by: Option<uuid::Uuid>) -> Update<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let mut update = self.update::<R>();
        update.mark(Some(crate::time::Timestamp::now()), by);
        update
    }

    /// Brings the matching trashed rows of `R` back (`deleted_at`, `deleted_by` = `NULL`). Add the rows with
    /// `filter`; a live row is not matched. A unique index over live rows may refuse it (a live row took the value
    /// meanwhile): a unique violation ([`is_unique_violation`]).
    pub fn restore<R: super::trash::SoftDelete>(&self) -> Update<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let mut update = self.update::<R>();
        update.mark(None, None);
        update.shown = super::trash::Shown::Trashed;
        update
    }

    /// Deletes the matching trashed rows of `R` for good; a live row is not matched (trash it first).
    pub fn purge<R: super::trash::SoftDelete>(&self) -> Delete<'_, A, R>
    where
        R::Scope: AcceptedBy<A>,
    {
        let mut delete = self.delete::<R>();
        if let Some(trashed) = super::trash::condition::<R>(super::trash::Shown::Trashed) {
            delete.statement.and_where(trashed);
        }
        delete
    }
}

// Số giá trị tối đa một câu `INSERT` của `insert_many` gắn; danh sách dài hơn chia thành nhiều câu.
// Dưới trần một câu của cả hai database (SQLite 32 766, Postgres 65 535), còn chỗ
// cho giá trị mà `ON CONFLICT … WHERE` thêm; chữ câu cũng xa trần 1 000 000 byte mặc định của SQLite; các lô đầy
// lặp lại cùng một chữ câu nên bộ nhớ đệm prepared statement dùng lại được.
const MAX_INSERT_PARAMETERS: usize = 10_000;

// Số dòng mỗi câu: trần chia số cột (ít nhất một dòng, kể cả bảng rất nhiều cột).
fn rows_per_statement(columns: usize) -> u64 {
    u64::try_from(Ord::max(MAX_INSERT_PARAMETERS / Ord::max(columns, 1), 1)).unwrap_or(1)
}

// Một câu `INSERT` của lô và số dòng nó mang (upsert có điều kiện khách phải đổi đủ chừng ấy dòng).
struct Chunk {
    statement: sea_query::InsertStatement,
    rows: u64,
}

// Savepoint bọc các lô của một `insert_many` nhiều câu: lỗi ở lô sau thì gỡ cả lô trước, như một câu duy nhất.
// Cú pháp `SAVEPOINT` / `RELEASE SAVEPOINT` / `ROLLBACK TO SAVEPOINT` giống nhau trên SQLite và Postgres.
const INSERT_SAVEPOINT: &str = "kernel_insert_many";

/// An `INSERT`, see [`Tx::insert`].
#[non_exhaustive]
pub struct Insert<'t, A, R> {
    tx: &'t Tx<A>,
    // Giá trị của từng dòng, theo thứ tự `R::COLUMNS`. Câu `INSERT` (mỗi lô ≤ `MAX_INSERT_PARAMETERS` giá trị) dựng
    // lúc `exec`, khi đã biết mệnh đề `ON CONFLICT`.
    rows: Vec<Vec<sea_query::Value>>,
    conflict: Option<OnConflict>,
    // Cột đích của một upsert có `DO UPDATE` (`on_conflict_update` / `on_conflict_set`): hai dòng cùng khoá trong một
    // lệnh bị từ chối trước khi gửi (Postgres báo lỗi, SQLite thì cập nhật hai lần).
    update_target: Option<Vec<&'static str>>,
    error: Option<Error>,
    tenant: Option<uuid::Uuid>,
    guarded: bool,
    _marker: PhantomData<fn() -> R>,
}

impl<A: Access, R: Record> Insert<'_, A, R> {
    /// `ON CONFLICT (target) DO NOTHING`: a row that collides with an existing one is skipped (count 0).
    #[must_use]
    pub fn on_conflict_do_nothing<const N: usize>(mut self, target: [ColName<R>; N]) -> Self {
        let mut conflict = OnConflict::columns(target.iter().map(|c| Alias::new(c.name)));
        conflict.do_nothing();
        // Thay hẳn mệnh đề trước (nếu có): `DO NOTHING` không cập nhật, không có điều kiện khách.
        self.update_target = None;
        self.guarded = false;
        self.set_conflict(&conflict);
        self
    }

    /// `ON CONFLICT (target) DO UPDATE SET <update> = excluded.<update>`. On a tenant handle the kernel adds
    /// the condition "the existing row belongs to this tenant": a unique key without `tenant_id` can never
    /// let one tenant overwrite another tenant's row — such a collision is `UNIQUE_VIOLATION`. `update`
    /// lists settable columns (`R::X.updated()`), so `tenant_id` cannot be in it:
    ///
    /// ```compile_fail,E0599
    /// # use autoxide_kernel::db::{Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey, code: String }
    /// fn upsert(tx: &TenantTx, note: Note) {
    ///     let _ = tx.insert(note).on_conflict_update([Note::CODE.key()], [Note::TENANT_ID.updated()]);
    /// }
    /// ```
    ///
    /// Control (one token differs, it compiles):
    ///
    /// ```no_run
    /// # use autoxide_kernel::db::{Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey, code: String }
    /// fn upsert(tx: &TenantTx, note: Note) {
    ///     let _ = tx.insert(note).on_conflict_update([Note::CODE.key()], [Note::CODE.updated()]);
    /// }
    /// ```
    #[must_use]
    pub fn on_conflict_update<const N: usize, const M: usize>(
        mut self,
        target: [ColName<R>; N],
        update: [Updated<R>; M],
    ) -> Self {
        self.refuse_empty_update(M);
        self.update_target = Some(target.iter().map(|c| c.name).collect());
        let mut conflict = OnConflict::columns(target.iter().map(|c| Alias::new(c.name)));
        conflict.update_columns(update.iter().map(|c| Alias::new(c.name)));
        if let Some(tenant) = self.tenant {
            conflict.action_and_where(tenant_filter::<R>(tenant));
            self.guarded = true;
        }
        self.set_conflict(&conflict);
        self
    }

    /// `ON CONFLICT (target) DO UPDATE SET <column> = <expr>, …`: on a collision, each column of `set` takes the
    /// value of its expression, whose columns read the existing row — a counter that adds up without a prior read
    /// (`[R::FAILURES.set_to(R::FAILURES.expr() + Expr::value(1))]`); concurrent upserts of the same key all count.
    /// The tenant rule is the one of [`on_conflict_update`](Self::on_conflict_update): on a tenant handle the update
    /// only touches a row of this tenant, and a collision with a row of another tenant is `UNIQUE_VIOLATION`. An
    /// empty `set` is an error when the insert runs (use [`on_conflict_do_nothing`](Self::on_conflict_do_nothing)).
    #[must_use]
    pub fn on_conflict_set<const N: usize, const M: usize>(
        mut self,
        target: [ColName<R>; N],
        set: [Assignment<R>; M],
    ) -> Self {
        self.refuse_empty_update(M);
        self.update_target = Some(target.iter().map(|c| c.name).collect());
        let mut conflict = OnConflict::columns(target.iter().map(|c| Alias::new(c.name)));
        for assignment in set {
            if self.error.is_none() {
                self.error = foreign_sub(&assignment.subs, self.tx.access());
            }
            conflict.value(Alias::new(assignment.name), assignment.inner);
        }
        if let Some(tenant) = self.tenant {
            conflict.action_and_where(tenant_filter::<R>(tenant));
            self.guarded = true;
        }
        self.set_conflict(&conflict);
        self
    }

    // `DO UPDATE SET` không có cột nào là câu sai cú pháp trên cả hai database: báo lỗi rõ trước khi gửi (muốn bỏ qua
    // dòng trùng thì dùng `on_conflict_do_nothing`).
    fn refuse_empty_update(&mut self, columns: usize) {
        if columns == 0 {
            self.error.get_or_insert_with(|| {
                Error::internal(format!(
                    "upsert into `{}` with an empty update list: list at least one column, or use \
                     `on_conflict_do_nothing`",
                    R::TABLE
                ))
            });
        }
    }

    // Mỗi lô mang cùng mệnh đề `ON CONFLICT`.
    fn set_conflict(&mut self, conflict: &OnConflict) {
        self.conflict = Some(conflict.clone());
    }

    // Lỗi khi hai dòng của một upsert `DO UPDATE` trùng khoá đích: một lệnh không cập nhật một dòng hai lần. Postgres
    // từ chối (`ON CONFLICT DO UPDATE command cannot affect row a second time`), SQLite thì áp lần lượt — kernel báo
    // cùng một lỗi trên cả hai, kể cả khi hai dòng rơi vào hai lô khác nhau.
    fn duplicate_key(&self) -> Option<Error> {
        let target = self.update_target.as_ref()?;
        let positions: Vec<usize> = target
            .iter()
            .filter_map(|name| R::COLUMNS.iter().position(|column| column == name))
            .collect();
        let mut seen = std::collections::HashSet::new();
        self.rows.iter().find_map(|row| {
            let key: Vec<&sea_query::Value> =
                positions.iter().filter_map(|&index| row.get(index)).collect();
            // Khoá có NULL không va chạm trong unique index (cả hai database): không tính là trùng.
            if key.iter().any(|value| **value == value.as_null()) {
                return None;
            }
            let key: Vec<String> = key.iter().map(|value| format!("{value:?}")).collect();
            (!seen.insert(key)).then(|| {
                Error::internal(format!(
                    "upsert into `{}`: two rows have the same ({}); merge them before sending",
                    R::TABLE,
                    target.join(", ")
                ))
            })
        })
    }

    /// Runs it; the number of rows inserted or updated (summed over the statements of a long list). An upsert that
    /// updates on a collision (`on_conflict_update`, `on_conflict_set`) refuses two rows with the same target key, on
    /// both databases.
    pub async fn exec(mut self) -> Result<u64, Error> {
        if let Some(error) = self.error.take().or_else(|| self.duplicate_key()) {
            return Err(error);
        }
        let chunks = insert_chunks::<R>(std::mem::take(&mut self.rows), self.conflict.as_ref())?;
        let connection = self.tx.connection();
        match chunks.as_slice() {
            [] => Ok(0),
            // Một câu không có điều kiện khách: database tự bảo đảm câu đó trọn vẹn hay không có gì.
            [chunk] if !self.guarded => run_chunk(&connection, chunk, false).await,
            // Nhiều câu, hay upsert có điều kiện khách (câu chạy xong nhưng bỏ dòng của khách khác thì phải gỡ cả
            // những dòng nó đã ghi): bọc savepoint.
            chunks => {
                let savepoint = |verb: &str| {
                    connection.execute(crate::database::statement(
                        connection.backend(),
                        format!("{verb} {INSERT_SAVEPOINT}"),
                        [],
                    ))
                };
                savepoint("SAVEPOINT").await?;
                let mut changed: u64 = 0;
                for chunk in chunks {
                    match run_chunk(&connection, chunk, self.guarded).await {
                        Ok(count) => changed += count,
                        Err(error) => {
                            // Gỡ các lô đã chạy; Postgres cũng cần bước này để transaction dùng tiếp được sau lỗi.
                            // Gỡ không được thì transaction đã hỏng: trả lỗi gốc, người gọi rollback cả transaction.
                            if let Err(undo) = savepoint("ROLLBACK TO SAVEPOINT").await {
                                tracing::warn!(error = %undo, "insert_many: rollback to savepoint failed");
                            } else if let Err(release) = savepoint("RELEASE SAVEPOINT").await {
                                tracing::warn!(error = %release, "insert_many: release of savepoint failed");
                            }
                            return Err(error);
                        }
                    }
                }
                savepoint("RELEASE SAVEPOINT").await?;
                Ok(changed)
            }
        }
    }
}

// Các câu `INSERT` của `rows` (giá trị theo thứ tự `R::COLUMNS`), mỗi câu ≤ `MAX_INSERT_PARAMETERS` giá trị, cùng mệnh
// đề `ON CONFLICT`. Nhận hẳn `rows` (không chép): bộ nhớ đỉnh như khi câu dựng sẵn.
fn insert_chunks<R: Record>(
    rows: Vec<Vec<sea_query::Value>>,
    conflict: Option<&OnConflict>,
) -> Result<Vec<Chunk>, Error> {
    let mut template = Query::insert();
    template.into_table(table::<R>()).columns(R::COLUMNS.iter().map(|c| Alias::new(*c)));
    let per_statement = usize::try_from(rows_per_statement(R::COLUMNS.len())).unwrap_or(1);
    let mut chunks: Vec<Chunk> = Vec::new();
    for row in rows {
        if chunks.last().is_none_or(|chunk| chunk.rows as usize == per_statement) {
            chunks.push(Chunk { statement: template.clone(), rows: 0 });
        }
        if let Some(chunk) = chunks.last_mut() {
            // Chỉ lỗi khi số giá trị khác số cột; derive sinh cả hai từ cùng danh sách trường.
            chunk
                .statement
                .values(row.into_iter().map(sea_query::Expr::val))
                .map_err(|failure| Error::internal(failure.to_string()))?;
            chunk.rows += 1;
        }
    }
    if let Some(conflict) = conflict {
        for chunk in &mut chunks {
            chunk.statement.on_conflict(conflict.clone());
        }
    }
    Ok(chunks)
}

// `INSERT` thuần (không `ON CONFLICT`) của `rows`, cho bước dữ liệu của migration (`MigrationDb::insert_many`). Không
// savepoint: lỗi nào cũng huỷ cả transaction của migration.
pub(super) async fn insert_plain<R: Record>(
    connection: &super::handle::Connection<'_>,
    rows: impl IntoIterator<Item = R>,
) -> Result<u64, Error> {
    let rows = rows
        .into_iter()
        .map(|row| row.values().into_iter().map(|value| value.0).collect())
        .collect();
    let mut inserted = 0;
    for chunk in insert_chunks::<R>(rows, None)? {
        inserted += run_chunk(connection, &chunk, false).await?;
    }
    Ok(inserted)
}

// Chạy một lô; `guarded` (upsert có điều kiện khách): đổi ít dòng hơn số gửi là đụng dòng của khách khác.
async fn run_chunk(
    connection: &super::handle::Connection<'_>,
    chunk: &Chunk,
    guarded: bool,
) -> Result<u64, Error> {
    let changed = connection.execute(connection.build(&chunk.statement)).await?;
    if guarded && changed < chunk.rows {
        // `DO UPDATE … WHERE tenant_id = <khách>` bỏ qua dòng nào thì dòng đó đụng dòng của khách khác: báo
        // lỗi (`exec` gỡ savepoint), không lặng lẽ bỏ dòng.
        return Err(unique_violation());
    }
    Ok(changed)
}

/// An `UPDATE`, see [`Tx::update`].
#[non_exhaustive]
pub struct Update<'t, A, R> {
    tx: &'t Tx<A>,
    statement: sea_query::UpdateStatement,
    has_set: bool,
    error: Option<Error>,
    // Dòng nào của bảng có thùng rác được đổi; điều kiện thêm lúc chạy (`settle`).
    shown: super::trash::Shown,
    _marker: PhantomData<fn() -> R>,
}

impl<A: Access, R: super::trash::SoftDelete> Update<'_, A, R> {
    /// Changes trashed rows too, not only live ones.
    #[must_use]
    pub fn with_deleted(mut self) -> Self {
        self.shown = super::trash::Shown::All;
        self
    }

    /// Changes trashed rows only.
    #[must_use]
    pub fn only_deleted(mut self) -> Self {
        self.shown = super::trash::Shown::Trashed;
        self
    }

    // `SET deleted_at = at, deleted_by = by` (đưa vào hay lấy ra khỏi thùng rác).
    fn mark(&mut self, at: Option<crate::time::Timestamp>, by: Option<uuid::Uuid>) {
        use super::value::DbValue as _;
        self.statement.value(Alias::new(super::trash::DELETED_AT), at.into_value().0);
        self.statement.value(Alias::new(super::trash::DELETED_BY), by.into_value().0);
        self.has_set = true;
    }
}

impl<A: Access, R: Record> Update<'_, A, R> {
    // Điều kiện thùng rác, thêm một lần ngay trước khi chạy.
    fn settle(&mut self) {
        if let Some(condition) = super::trash::condition::<R>(self.shown) {
            self.statement.and_where(condition);
        }
        self.shown = super::trash::Shown::All;
    }

    /// `SET column = value`. Only `Settable` values: the tenant column is not, so it cannot move a row
    /// to another tenant:
    ///
    /// ```compile_fail,E0277
    /// # use autoxide_kernel::db::{Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
    /// fn change(tx: &TenantTx, other: TenantKey) { let _ = tx.update::<Note>().set(Note::TENANT_ID, other); }
    /// ```
    ///
    /// Control (one token differs, it compiles):
    ///
    /// ```no_run
    /// # use autoxide_kernel::db::{Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
    /// fn change(tx: &TenantTx, other: uuid::Uuid) { let _ = tx.update::<Note>().set(Note::ID, other); }
    /// ```
    #[must_use]
    pub fn set<T: Settable>(mut self, column: Col<R, T>, value: T) -> Self {
        self.statement.value(Alias::new(column.name()), value.into_value().0);
        self.has_set = true;
        self
    }

    /// `SET column = expr` (e.g. `R::COUNT.expr() + Expr::value(1)`).
    #[must_use]
    pub fn set_expr<T: Settable>(mut self, column: Col<R, T>, expr: Expr<R, T>) -> Self {
        if self.error.is_none() {
            self.error = foreign_sub(&expr.subs, self.tx.access());
        }
        self.statement.value(Alias::new(column.name()), expr.inner);
        self.has_set = true;
        self
    }

    /// `SET column = column + delta`, only on rows where the result stays within `bounds` and within the range of
    /// the column type (`i32` or `i64`): no prior read, no overflow; the same on both databases (SQLite stores any
    /// 64-bit integer, PostgreSQL refuses an `INTEGER` past `i32`): an out-of-bounds or overflowing change updates
    /// 0 rows.
    #[must_use]
    pub fn adjust<T: Integer>(mut self, column: Col<R, T>, delta: i64, bounds: Bounds) -> Self {
        // `floor <= c + Δ <= ceiling` viết lại thành `floor − Δ <= c <= ceiling − Δ` để database không phải tính
        // `c + Δ` (có thể tràn) khi xét điều kiện; vế vượt khỏi `i64` luôn đúng nên bỏ. Cận được kẹp vào dải của
        // kiểu cột: cột `i32` cộng quá `i32::MAX` thì không dòng nào đổi, trên cả hai database.
        let floor = Ord::max(bounds.floor, T::MIN);
        let ceiling = Ord::min(bounds.ceiling, T::MAX);
        let low = i128::from(floor) - i128::from(delta);
        let high = i128::from(ceiling) - i128::from(delta);
        if low > high || low > i128::from(i64::MAX) || high < i128::from(i64::MIN) {
            self.statement.and_where(sea_query::Expr::val(1).eq(0));
        }
        if let Ok(low) = i64::try_from(low) {
            self.statement.and_where(column.sq().gte(low));
        }
        if let Ok(high) = i64::try_from(high) {
            self.statement.and_where(column.sq().lte(high));
        }
        self.statement.value(
            Alias::new(column.name()),
            sea_query::Expr::col(Alias::new(column.name())).add(delta),
        );
        self.has_set = true;
        self
    }

    /// Adds a condition (AND).
    #[must_use]
    pub fn filter(mut self, condition: Cond<R>) -> Self {
        if self.error.is_none() {
            self.error = foreign_sub(&condition.subs, self.tx.access());
        }
        let backend = self.tx.connection().backend();
        self.statement.cond_where(condition.render(backend));
        self
    }

    /// Runs it; the number of rows changed.
    pub async fn exec(mut self) -> Result<u64, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if !self.has_set {
            return Err(Error::internal("`update` without `set`"));
        }
        self.settle();
        let connection = self.tx.connection();
        connection.execute(connection.build(&self.statement)).await
    }

    /// Runs it and reads the changed rows back (`RETURNING`, on both databases).
    pub async fn returning(mut self) -> Result<Vec<R>, Error> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        if !self.has_set {
            return Err(Error::internal("`update` without `set`"));
        }
        self.settle();
        self.statement.returning(ReturningClause::Columns(
            R::COLUMNS.iter().map(|column| Alias::new(*column).into()).collect(),
        ));
        let connection = self.tx.connection();
        let rows = connection.all(connection.build(&self.statement)).await?;
        rows.iter().map(|row| R::read(&super::Row(row))).collect()
    }
}

/// A `DELETE`, see [`Tx::delete`].
#[non_exhaustive]
pub struct Delete<'t, A, R> {
    tx: &'t Tx<A>,
    statement: sea_query::DeleteStatement,
    error: Option<Error>,
    _marker: PhantomData<fn() -> R>,
}

impl<A: Access, R: Record> Delete<'_, A, R> {
    /// Adds a condition (AND).
    #[must_use]
    pub fn filter(mut self, condition: Cond<R>) -> Self {
        if self.error.is_none() {
            self.error = foreign_sub(&condition.subs, self.tx.access());
        }
        let backend = self.tx.connection().backend();
        self.statement.cond_where(condition.render(backend));
        self
    }

    /// Runs it; the number of rows deleted.
    pub async fn exec(self) -> Result<u64, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let connection = self.tx.connection();
        connection.execute(connection.build(&self.statement)).await
    }
}
