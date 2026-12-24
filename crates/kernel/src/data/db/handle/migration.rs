//! The handle a data step of a migration gets ([`MigrationDb`]).

use std::collections::HashSet;

use sea_orm::sea_query::{self, Alias, CaseStatement, ExprTrait as _, Query, ValueTuple};
use sea_orm::{ConnectionTrait, DbBackend};

use super::super::record::{Record, Scope as _, Updated, scope_error, table};
use super::{
    Connection, EveryTenant, Executor, Handle, Inner, RawConnection, sealed, sealed_executor,
};
use crate::config::DatabaseBackend;
use crate::error::Error;

/// The handle of a migration's data step (`plan.data(…)`), on the migration's own transaction, across every tenant
/// (a migration runs once for the whole database): no tenant filter, no trash filter.
///
/// Read with [`find`](crate::db::Queries::find) and write with [`update_by_key`](Self::update_by_key) and
/// [`insert_many`](Self::insert_many), through a record declared **in the migration file**, with only the columns the step needs as they were at that migration.
/// Never use the module's own records: they follow the current schema, while a migration runs forever on the schema
/// of its own time. Such a record is not listed in `Manifest::records` (the startup check compares records with the
/// current schema) and has no `#[record(soft_delete)]` (a data step fills trashed rows too).
///
/// ```ignore
/// #[derive(Record)]
/// #[record(table = "notes_note", scope = tenant)]
/// struct Note {
///     #[record(primary_key)]
///     id: Uuid,
///     tenant_id: TenantKey,
///     title: String,
///     title_folded: String,
/// }
///
/// let mut after = Uuid::nil();
/// loop {
///     let batch = db.find::<Note>().filter(Note::ID.gt(after)).order_asc(Note::ID).limit(500).all().await?;
///     let Some(last) = batch.last() else { return Ok(()) };
///     after = last.id;
///     let filled = batch.into_iter().map(|note| Note { title_folded: fold(&note.title), ..note });
///     db.update_by_key(filled, [Note::TITLE_FOLDED.updated()]).await?;
/// }
/// ```
//
// Bọc kết nối thô của transaction migration (`Inner::Legacy`): không gắn khách, nên chốt chặn khách không áp —
// migration chạy một lần cho mọi khách.
pub struct MigrationDb<'a> {
    connection: &'a (dyn RawConnection + 'a),
    access: EveryTenant,
}

impl<'a> MigrationDb<'a> {
    pub(crate) fn of<C: ConnectionTrait>(connection: &'a C) -> Self {
        MigrationDb { connection, access: EveryTenant }
    }

    /// The database the migration runs on.
    pub fn backend(&self) -> DatabaseBackend {
        backend_of(self.connection.backend())
    }

    /// Writes `columns` of each of `rows` to the stored row with the same primary key — and, for a tenant record, the
    /// same `tenant_id`, so a key that is unique only within a tenant never reaches another tenant's row. Other columns
    /// are left as they are; a row that is not stored is skipped. Returns the number of stored rows matched, written
    /// even when a value was already the same.
    ///
    /// The rows are sent as `UPDATE … SET <column> = CASE WHEN <key> = … THEN … ELSE <column> END … WHERE <key> IN
    /// (…)` (`(tenant_id, <key>)` for a tenant record), at most 500 rows per statement (well under the bound-value
    /// limit of both databases), so a batch of rows is one round trip, not one per row; the same statements run on
    /// SQLite and Postgres. Writing the same values again changes nothing, so a step that computes them from the row
    /// can run again safely.
    ///
    /// Errors (before anything is sent): `R` has no `#[record(primary_key)]`, `columns` is empty or lists the key, two
    /// of `rows` have the same key (and tenant), or `R` is a `global` record on a tenant table.
    //
    // Nhận `rows` theo giá trị (`IntoIterator<Item = R>`): `Record::values` lấy `self` (move), nên không mượn được.
    // Giá trị kiểu JSON (`serde_json::Value`) gửi dạng `jsonb` trên Postgres: vào cột `text` thì `CASE` báo lỗi khác kiểu
    // (`SET col = $1` thì ép được) — builder của `Plan` không có cột JSON, đọc JSON từ cột text cũng không được, nên
    // chưa gặp.
    pub async fn update_by_key<R: Record, const N: usize>(
        &self,
        rows: impl IntoIterator<Item = R>,
        columns: [Updated<R>; N],
    ) -> Result<u64, Error> {
        // Như `find`: record `global` trên bảng cấp khách bị từ chối.
        if let Some(error) = scope_error::<R>(&self.access) {
            return Err(error);
        }
        let plan = KeyedUpdate::<R>::new(&columns)?;
        let rows = plan.rows(rows)?;
        let connection = self.connection();
        let mut changed = 0;
        for chunk in rows.chunks(plan.rows_per_statement()) {
            let statement = plan.statement(chunk);
            changed += connection.execute(connection.build(&statement)).await?;
        }
        Ok(changed)
    }

    /// Adds `rows` (an empty list does nothing) and returns how many. The record names every `NOT NULL` column without
    /// a default; a row of a tenant record carries its own `tenant_id` (`TenantKey`, read from the row it is made
    /// from), because this handle has no tenant.
    ///
    /// A long list is sent as several statements of at most 10 000 bound values each, so it works on both databases;
    /// still read and add in batches rather than holding a large table in memory. A row that breaks a unique index is
    /// an error: return it, never go on after it. The migration's transaction, hence the whole step, is then rolled back;
    /// a step that went on would keep some of the rows on SQLite and fail on Postgres. A step that may find some rows already there reads them first.
    ///
    /// Errors before anything is sent: `R` is a `global` record on a tenant table.
    ///
    /// ```ignore
    /// let spans = batch.iter().map(|price| Span { id: Uuid::now_v7(), tenant_id: price.tenant_id, /* … */ });
    /// db.insert_many(spans).await?;
    /// ```
    pub async fn insert_many<R: Record>(
        &self,
        rows: impl IntoIterator<Item = R>,
    ) -> Result<u64, Error> {
        if let Some(error) = scope_error::<R>(&self.access) {
            return Err(error);
        }
        super::super::write::insert_plain(&self.connection(), rows).await
    }
}

/// Most rows one statement of [`MigrationDb::update_by_key`] carries.
//
// Mỗi dòng gắn (khoá trong `IN`) + (khoá + giá trị trong mỗi `CASE`); record cấp khách gắn thêm `tenant_id` ở mỗi chỗ
// có khoá. Trần thực tế còn chia theo số cột (`KeyedUpdate::rows_per_statement`). 500 dòng: `CASE` dò tuần tự từng
// nhánh, lô lớn hơn tốn CPU mà không bớt lượt đi về đáng kể.
const ROWS_PER_STATEMENT: usize = 500;
/// Most bound values in one statement of [`MigrationDb::update_by_key`]: far under SQLite's 32 766 and Postgres's
/// 65 535.
const BINDS_PER_STATEMENT: usize = 10_000;

/// What `update_by_key` writes: the key column, `tenant_id` of a tenant record and the written columns, by position in
/// `R::COLUMNS`.
struct KeyedUpdate<R> {
    key: (&'static str, usize),
    tenant: Option<usize>,
    columns: Vec<(&'static str, usize)>,
    _marker: std::marker::PhantomData<fn() -> R>,
}

/// One row to write: its tenant (tenant record only), its key, then the values of the written columns (in
/// `KeyedUpdate::columns` order).
struct KeyedRow {
    tenant: Option<sea_query::Value>,
    key: sea_query::Value,
    values: Vec<sea_query::Value>,
}

const TENANT_ID: &str = "tenant_id";

impl<R: Record> KeyedUpdate<R> {
    fn new(columns: &[Updated<R>]) -> Result<Self, Error> {
        let refuse =
            |why: String| Err(Error::internal(format!("update_by_key on `{}`: {why}", R::TABLE)));
        let Some(key) = R::PRIMARY_KEY else {
            return refuse("the record declares no `#[record(primary_key)]`".to_owned());
        };
        if columns.is_empty() {
            return refuse("no column to write".to_owned());
        }
        let mut written = Vec::with_capacity(columns.len());
        for column in columns {
            if column.name == key {
                return refuse(format!("`{key}` is the primary key, it cannot be written"));
            }
            if written.iter().any(|(name, _)| *name == column.name) {
                return refuse(format!("`{}` is listed twice", column.name));
            }
            written.push((column.name, position::<R>(column.name)?));
        }
        // Record cấp khách luôn có `tenant_id` (derive bắt buộc); khoá chính của nó có thể chỉ duy nhất trong một khách.
        let tenant = if R::Scope::TENANT && key != TENANT_ID {
            Some(position::<R>(TENANT_ID)?)
        } else {
            None
        };
        Ok(KeyedUpdate {
            key: (key, position::<R>(key)?),
            tenant,
            columns: written,
            _marker: std::marker::PhantomData,
        })
    }

    /// The key and written values of each row; two rows with the same key (and tenant) are refused (which one would
    /// win?).
    fn rows(&self, rows: impl IntoIterator<Item = R>) -> Result<Vec<KeyedRow>, Error> {
        let mut seen = HashSet::new();
        let mut keyed = Vec::new();
        for row in rows {
            let mut values: Vec<Option<sea_query::Value>> =
                row.values().into_iter().map(|value| Some(value.0)).collect();
            let mut take = |index: usize| {
                values.get_mut(index).and_then(Option::take).ok_or_else(|| {
                    Error::internal(format!(
                        "update_by_key on `{}`: a row lacks a column",
                        R::TABLE
                    ))
                })
            };
            let key = take(self.key.1)?;
            let tenant = self.tenant.map(&mut take).transpose()?;
            // So theo dạng `Debug` của giá trị (như kiểm khoá trùng của upsert): `sea_query::Value` không có `Hash`
            // ở bản dựng của kernel.
            if !seen.insert(format!("{tenant:?} {key:?}")) {
                return Err(Error::internal(format!(
                    "update_by_key on `{}`: two rows have the same `{}`; send each stored row once",
                    R::TABLE,
                    self.key.0
                )));
            }
            let values =
                self.columns.iter().map(|(_, index)| take(*index)).collect::<Result<_, _>>()?;
            keyed.push(KeyedRow { tenant, key, values });
        }
        Ok(keyed)
    }

    fn rows_per_statement(&self) -> usize {
        let identity = if self.tenant.is_some() { 2 } else { 1 };
        let per_row = identity + (identity + 1) * self.columns.len();
        (BINDS_PER_STATEMENT / per_row).clamp(1, ROWS_PER_STATEMENT)
    }

    // `UPDATE <table> SET <c> = CASE WHEN <key> = k1 THEN v1 … ELSE <c> END, … WHERE <key> IN (k1, …)`; record cấp
    // khách so cả `tenant_id` (`WHEN tenant_id = t1 AND <key> = k1`, `WHERE (tenant_id, <key>) IN ((t1, k1), …)` — cú
    // pháp row value, SQLite từ 3.15). `ELSE <c>` giữ giá trị cũ nếu không nhánh nào khớp (không xảy ra vì `WHERE` chỉ
    // chọn dòng có trong lô), và cho Postgres một nhánh mang đúng kiểu cột.
    fn statement(&self, rows: &[KeyedRow]) -> sea_query::UpdateStatement {
        let key = || sea_query::Expr::col(Alias::new(self.key.0));
        let tenant = || sea_query::Expr::col(Alias::new(TENANT_ID));
        let matches = |row: &KeyedRow| match &row.tenant {
            Some(owner) => tenant().eq(owner.clone()).and(key().eq(row.key.clone())),
            None => key().eq(row.key.clone()),
        };
        let mut statement = Query::update();
        statement.table(table::<R>());
        for (position, (name, _)) in self.columns.iter().enumerate() {
            let mut case = CaseStatement::new();
            for row in rows {
                let value = row.values.get(position).cloned().unwrap_or_else(|| row.key.as_null());
                case = case.case(matches(row), sea_query::Expr::val(value));
            }
            let case = case.finally(sea_query::Expr::col(Alias::new(*name)));
            statement.value(Alias::new(*name), case);
        }
        if self.tenant.is_some() {
            statement.and_where(sea_query::Expr::tuple([tenant(), key()]).in_tuples(
                rows.iter().map(|row| {
                    let owner = row.tenant.clone().unwrap_or_else(|| row.key.as_null());
                    ValueTuple::Two(owner, row.key.clone())
                }),
            ));
        } else {
            statement.and_where(key().is_in(rows.iter().map(|row| row.key.clone())));
        }
        statement
    }
}

/// Position of `column` in `R::COLUMNS`.
fn position<R: Record>(column: &str) -> Result<usize, Error> {
    R::COLUMNS.iter().position(|name| *name == column).ok_or_else(|| {
        Error::internal(format!("update_by_key on `{}`: no column `{column}`", R::TABLE))
    })
}

pub(crate) fn backend_of(backend: DbBackend) -> DatabaseBackend {
    match backend {
        DbBackend::Postgres => DatabaseBackend::Postgres,
        // Kernel chỉ mở được SQLite và Postgres (`DatabaseUrl` từ chối loại khác).
        _ => DatabaseBackend::Sqlite,
    }
}

impl std::fmt::Debug for MigrationDb<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MigrationDb").finish_non_exhaustive()
    }
}

impl sealed::Sealed for MigrationDb<'_> {}

impl Handle for MigrationDb<'_> {
    type Access = EveryTenant;
    fn access(&self) -> &EveryTenant {
        &self.access
    }
    fn connection(&self) -> Connection<'_> {
        Connection(Inner::Legacy(self.connection), None, false)
    }
}

// `Executor`: hàm kernel nhận `Executor` (và `Via` khi đọc catalog) chạy được trên transaction của migration.
impl sealed_executor::Sealed for MigrationDb<'_> {}

impl Executor for MigrationDb<'_> {
    fn executor(&self) -> Connection<'_> {
        self.connection()
    }
}
