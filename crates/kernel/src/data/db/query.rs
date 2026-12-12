//! Reads: `find`, `select` + `group_by`, subqueries, keyset pages, row locks (write transactions only).

use std::marker::PhantomData;

use sea_orm::sea_query::{self, LockType, Query, SelectStatement};
use uuid::Uuid;

use super::grouped::Grouped;
use super::handle::{AcceptedBy, Access, Handle, Tx, tenant_of_handle};
use super::record::{
    Col, Cond, Keys, On, Record, Scope as _, Selection, Split, SubOrigin, Subs, count, foreign_sub,
    global_check, outside_control_plane_check, qualified, scope_error, table, tenant_filter,
};
use super::value::{DbValue, FromRow, Row, SortKey, TieKey, UuidKey};
use crate::error::Error;
use crate::pagination::{Order, Page, PageRequest, Pagination, SortValue};

/// The "column" name in the cursor of [`Find::page_tiers`].
const TIER: &str = "tier";

/// Query entry points, on every handle (`use autoxide_kernel::db::Queries as _;`).
pub trait Queries: Handle + Sized {
    /// `SELECT` rows of `R`. On a tenant handle a tenant record is filtered by the tenant; a tenant record
    /// on a control-plane handle does not compile ([`AcceptedBy`]).
    fn find<R: Record>(&self) -> Find<'_, Self, R>
    where
        R::Scope: AcceptedBy<Self::Access>,
    {
        let mut statement = Query::select();
        statement.from(table::<R>());
        for column in R::COLUMNS {
            statement.expr(super::record::qualified::<R>(column));
        }
        let tenant = tenant_of_handle::<Self, R>(self);
        if let Some(tenant) = tenant {
            statement.and_where(tenant_filter::<R>(tenant));
        }
        let error = scope_error::<R>(self.access());
        Find {
            handle: self,
            statement,
            joined: Vec::new(),
            left_joined: Vec::new(),
            error,
            within: None,
            shaped: false,
            shown: super::trash::Shown::Live,
            split: None,
            tenant,
            narrowed: false,
            _marker: PhantomData,
        }
    }

    /// A subquery selecting `column` of `S` (for `Col::in_sub`), filtered by tenant like `find`. It remembers
    /// the tenant of this handle: a query of another handle refuses it.
    fn sub<S: Record, T: DbValue>(&self, column: Col<S, T>) -> Sub<S, T>
    where
        S::Scope: AcceptedBy<Self::Access>,
    {
        let mut statement = Query::select();
        statement.from(table::<S>()).expr(column.sq());
        if let Some(tenant) = tenant_of_handle::<Self, S>(self) {
            statement.and_where(tenant_filter::<S>(tenant));
        }
        // Câu con trên bảng có thùng rác chỉ thấy dòng còn sống, như `find`.
        if let Some(live) = super::trash::condition::<S>(super::trash::Shown::Live) {
            statement.and_where(live);
        }
        // Subquery trên bảng của khách mang khách của handle; trên bảng control-plane thì không gắn khách.
        let subs = match (global_check::<S>(), outside_control_plane_check::<S>(self.access())) {
            (Some(table), _) => vec![SubOrigin::Refused(table)],
            (None, Some(table)) => vec![SubOrigin::OutsideControlPlane(table)],
            (None, None) if S::Scope::TENANT => {
                vec![SubOrigin::Handle(self.access().tenant(), self.access().control_plane_rows())]
            }
            (None, None) => Vec::new(),
        };
        Sub { statement, subs, backend: self.connection().backend(), _marker: PhantomData }
    }
}

impl<H: Handle> Queries for H {}

/// A subquery built from a handle (already filtered by tenant), for `Col::in_sub`.
#[non_exhaustive]
pub struct Sub<S, T> {
    pub(crate) statement: SelectStatement,
    pub(crate) subs: Subs,
    // Database của handle dựng câu con: điều kiện thêm vào được dựng theo đúng database đó.
    backend: sea_orm::DbBackend,
    _marker: PhantomData<fn() -> (S, T)>,
}

impl<S: Record, T> Sub<S, T> {
    /// Adds a condition.
    #[must_use]
    pub fn filter(mut self, mut condition: Cond<S>) -> Self {
        // Subquery lồng bên trong phải cùng khách với query ngoài cùng: gom lên để query ngoài cùng kiểm.
        self.subs.extend(std::mem::take(&mut condition.subs));
        self.statement.cond_where(condition.render(self.backend));
        self
    }
}

/// A `SELECT` of rows of `R`, built step by step.
#[non_exhaustive]
pub struct Find<'h, H, R> {
    pub(super) handle: &'h H,
    pub(super) statement: SelectStatement,
    joined: Vec<&'static str>,
    left_joined: Vec<&'static str>,
    pub(super) error: Option<Error>,
    pub(super) within: Option<std::time::Duration>,
    // Câu đã có ORDER BY hay LIMIT (từ `order_*` / `limit`): `Grouped::page_ranked` tự sắp và tự đặt trần nên từ
    // chối câu đã có — thứ tự cũ đứng trước sẽ quyết trang và con trỏ bỏ nhóm âm thầm.
    pub(super) shaped: bool,
    // Dòng nào của bảng có thùng rác được thấy; điều kiện chỉ thêm vào câu lúc chạy (`settle`), để
    // `with_deleted` / `only_deleted` gọi ở bước nào cũng được.
    shown: super::trash::Shown,
    // Hai nhánh `a OR id IN (khoá)` của một điều kiện có gợi ý tách (`Cond::either`), chưa thêm vào câu: `page_keyed`
    // chạy chúng thành hai câu có LIMIT; mọi cách đọc khác thêm `(a OR id IN (khoá))` vào câu ở `settle`.
    split: Option<(sea_query::Condition, Keys)>,
    // Khách mà `find` đã lọc bảng theo (bảng cấp khách trên handle một khách): câu con của nhánh khoá lọc lại theo nó.
    tenant: Option<Uuid>,
    // FROM đã bị thay bởi đường chỉ mục chữ (`narrow_contains`): trang không chạy hai nhánh (nhánh khoá thay FROM).
    pub(super) narrowed: bool,
    _marker: PhantomData<fn() -> R>,
}

impl<'h, H: Handle, R: super::trash::SoftDelete> Find<'h, H, R> {
    /// Reads trashed rows too (a personal-data export, an audit), not only live ones.
    #[must_use]
    pub fn with_deleted(mut self) -> Self {
        self.shown = super::trash::Shown::All;
        self
    }

    /// Reads trashed rows only (the trash list).
    #[must_use]
    pub fn only_deleted(mut self) -> Self {
        self.shown = super::trash::Shown::Trashed;
        self
    }
}

impl<'h, H: Handle, R: Record> Find<'h, H, R> {
    // Thêm điều kiện thùng rác vào câu, đúng một lần, ngay trước khi chạy hay chuyển sang `select` / `with`: mọi đường
    // đọc đều qua đây nên không đường nào thấy dòng đã xoá khi người gọi không hỏi.
    pub(super) fn settle(&mut self) {
        if let Some(condition) = super::trash::condition::<R>(self.shown) {
            self.statement.and_where(condition);
        }
        self.shown = super::trash::Shown::All;
        if let Some((a, keys)) = self.split.take() {
            self.statement.cond_where(sea_query::Condition::any().add(a).add(keys.condition()));
        }
    }

    // Điều kiện mang subquery của handle khác (khách khác, hay "mọi khách") thì từ chối khi chạy.
    pub(super) fn check(&mut self, subs: &[SubOrigin]) {
        if self.error.is_none() {
            self.error = foreign_sub(subs, self.handle.access());
        }
    }

    /// Adds a condition (AND).
    #[must_use]
    pub fn filter(mut self, condition: Cond<R>) -> Self {
        self.check(&condition.subs);
        let backend = self.backend();
        let (condition, split) = condition.take_split();
        if let Some(Split { a, keys }) = split {
            let a = a.render(backend);
            if self.split.is_none() {
                self.split = Some((a, keys));
            } else {
                self.statement.cond_where(sea_query::Condition::any().add(a).add(keys.condition()));
            }
        }
        self.statement.cond_where(condition.render(backend));
        self
    }

    // Database của handle: điều kiện chỉ dựng xong khi biết nó (`Cond::render`).
    pub(crate) fn backend(&self) -> sea_orm::DbBackend {
        self.handle.connection().backend()
    }

    /// `INNER JOIN S ON …`. `S` is a table of the same module (the derive refuses records of other modules'
    /// tables) and is filtered by tenant too; on a handle over every tenant, a row of `S` only matches a row of the
    /// same tenant.
    #[must_use]
    pub fn join<S: Record>(mut self, on: On<R, S>) -> Self
    where
        S::Scope: AcceptedBy<H::Access>,
    {
        let mut condition = sea_query::Condition::all().add(on.expr);
        if let Some(same_tenant) = same_tenant::<H, R, S>(self.handle) {
            condition = condition.add(same_tenant);
        }
        // Bảng nối có thùng rác: dòng đã xoá không khớp.
        if let Some(live) = super::trash::condition::<S>(super::trash::Shown::Live) {
            condition = condition.add(live);
        }
        if self.error.is_none() {
            self.error = scope_error::<S>(self.handle.access());
        }
        self.statement.inner_join(table::<S>(), condition);
        self.joined.push(S::TABLE);
        self
    }

    /// `LEFT JOIN S ON …`: every row of the query stays, with `S`'s columns `NULL` when no row of `S` matches. `on`
    /// links `S` to `R` or to a record joined before (`R::ID.eq_col(S::R_ID)`, then `S::T_ID.eq_col(T::ID)`). The
    /// tenant filter of `S` goes into the `ON` condition, not into `WHERE`: a row of another tenant never matches,
    /// and a row of `R` without a match is kept. On a handle over every tenant, a row of `S` only matches a row of `A`
    /// of the same tenant. Read `S`'s columns with [`Col::left_joined`](super::Col::left_joined).
    #[must_use]
    pub fn left_join<A: Record, S: Record>(mut self, on: On<A, S>) -> Self
    where
        S::Scope: AcceptedBy<H::Access>,
    {
        let known = A::TABLE == R::TABLE
            || self.joined.contains(&A::TABLE)
            || self.left_joined.contains(&A::TABLE);
        if !known && self.error.is_none() {
            self.error = Some(Error::internal(format!(
                "`{}` is joined on `{}`, which is not in the query",
                S::TABLE,
                A::TABLE
            )));
        }
        let mut condition = sea_query::Condition::all().add(on.expr);
        if let Some(same_tenant) = same_tenant::<H, A, S>(self.handle) {
            condition = condition.add(same_tenant);
        }
        if let Some(live) = super::trash::condition::<S>(super::trash::Shown::Live) {
            condition = condition.add(live);
        }
        if self.error.is_none() {
            self.error = scope_error::<S>(self.handle.access());
        }
        self.statement.left_join(table::<S>(), condition);
        self.left_joined.push(S::TABLE);
        self
    }

    // Cột của bảng nối được chọn phải thuộc bảng đã nối; đọc kiểu không `Option` thì phải là INNER JOIN.
    fn check_joined(&mut self, tables: &[(&'static str, bool)]) {
        for (table, inner) in tables {
            if self.error.is_some() {
                return;
            }
            if self.joined.contains(table) {
                continue;
            }
            self.error = Some(if self.left_joined.contains(table) && *inner {
                Error::internal(format!(
                    "`{table}` is left-joined: select its columns with `left_joined()`"
                ))
            } else if self.left_joined.contains(table) {
                continue;
            } else {
                Error::internal(format!("`{table}` is selected but not joined"))
            });
        }
    }

    /// A condition on a record joined with [`join`](Self::join). Only inner-joined records are accepted: a
    /// condition in `WHERE` on a [`left_join`](Self::left_join)ed record would drop the rows it keeps, so put such
    /// a condition into the `on` of the left join instead.
    pub fn filter_joined<S: Record>(mut self, condition: Cond<S>) -> Result<Self, Error> {
        if !self.joined.contains(&S::TABLE) {
            return Err(Error::internal(format!("`{}` is filtered but not joined", S::TABLE)));
        }
        self.check(&condition.subs);
        let backend = self.backend();
        self.statement.cond_where(condition.render(backend));
        Ok(self)
    }

    /// `ORDER BY column ASC`.
    #[must_use]
    pub fn order_asc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.statement.order_by_expr(column.sq(), sea_query::Order::Asc);
        self.shaped = true;
        self
    }

    /// `ORDER BY column DESC`.
    #[must_use]
    pub fn order_desc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.statement.order_by_expr(column.sq(), sea_query::Order::Desc);
        self.shaped = true;
        self
    }

    /// At most `limit` rows. A list returned to a client is a [`page`](Self::page), never a bare limit.
    #[must_use]
    pub fn limit(mut self, limit: u64) -> Self {
        // Hai database đọc `LIMIT` là số có dấu 64 bit; cầu nối sang sqlx panic với `u64` lớn hơn, nên kẹp lại.
        self.statement.limit(limit.min(i64::MAX.unsigned_abs()));
        self.shaped = true;
        self
    }

    /// Stops the query when it runs longer than `limit`, or when the caller stops waiting: the database ends it
    /// and [`all`](Self::all) returns an error with code `db.query_timeout`. Every way of reading honours it
    /// (`all`, `one`, `exists`, `count`, `select`, and `page`, whose count and rows each get `limit`). For reads on a read handle only
    /// (on a write transaction the read fails). Use it for queries whose cost depends on what a caller sends
    /// (public search).
    #[must_use]
    pub fn within(mut self, limit: std::time::Duration) -> Self {
        self.within = Some(limit);
        self
    }

    /// Every matching row.
    pub async fn all(mut self) -> Result<Vec<R>, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.settle();
        read_rows(self.handle, &self.statement, self.within, R::read).await
    }

    /// The first matching row.
    pub async fn one(mut self) -> Result<Option<R>, Error> {
        self.statement.limit(1);
        Ok(self.all().await?.into_iter().next())
    }

    /// Whether any row matches: `SELECT 1 … LIMIT 1`, which stops at the first match (a `COUNT(*)` would read
    /// every matching row).
    pub async fn exists(mut self) -> Result<bool, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.settle();
        let statement = if self.shaped {
            // Đã có ORDER BY / LIMIT của người gọi: giữ nguyên câu, hỏi "có dòng nào" bên ngoài.
            let mut outer = Query::select();
            outer
                .expr(sea_query::Expr::val(1))
                .from_subquery(self.statement, sea_query::Alias::new("shaped"))
                .limit(1);
            outer
        } else {
            self.statement.clear_selects();
            self.statement.expr(sea_query::Expr::val(1)).limit(1);
            self.statement
        };
        let rows = read_rows(self.handle, &statement, self.within, |_| Ok(())).await?;
        Ok(!rows.is_empty())
    }

    /// The number of matching rows.
    pub async fn count(self) -> Result<i64, Error> {
        Ok(self.select((count::<R>(),)).all().await?.first().map_or(0, |(n,)| *n))
    }

    /// Selects expressions instead of whole rows: `select((R::A, sum(R::B)))`, then `group_by`. Each row
    /// reads as the tuple of the selected types.
    pub fn select<S: Selection<R>>(mut self, selection: S) -> Grouped<'h, H, R, S::Out> {
        self.settle();
        self.statement.clear_selects();
        self.check_joined(&selection.joined_tables());
        let mut selected = Vec::new();
        for (expr, subs) in selection.exprs() {
            self.check(&subs);
            self.statement.expr(expr.clone());
            selected.push(expr);
        }
        Grouped::new(self, selected)
    }

    /// Whole rows of `R` plus `selection` (columns of joined records, expressions): each row reads as
    /// `(R, (…))`. For a query that needs the row and a few joined values in one round trip, such as the signed-in
    /// user with their roles (`left_join` + [`Col::left_joined`](super::Col::left_joined)).
    pub fn with<S: Selection<R>>(mut self, selection: S) -> With<'h, H, R, S::Out> {
        self.settle();
        self.check_joined(&selection.joined_tables());
        for (expr, subs) in selection.exprs() {
            self.check(&subs);
            self.statement.expr(expr);
        }
        With { find: self, _marker: PhantomData }
    }

    /// One page ordered by the ID column `id` (UUIDv7, so newest first under `Order::Desc`), with the same
    /// keyset rules as the rest of the API (`limit`, `cursor`, `order`, optional `total`). The query must not
    /// already have an order or a limit.
    pub async fn page(self, id: Col<R, Uuid>, request: &PageRequest) -> Result<Page<R>, Error>
    where
        R: HasId,
    {
        self.page_keyed(id, HasId::id, request).await
    }

    /// Like [`page`](Self::page), keyed by another UUIDv7 column than `id` (e.g. a table whose primary key is
    /// composite and has a `uid` column for the cursor): `key_of` reads that column from a row. The column may be
    /// declared nullable (`Option<Uuid>`, a column added to an existing table and filled by a migration) but must
    /// be filled on every row: the two databases place `NULL` differently.
    ///
    /// `tenant_id` is not a key (every row of the tenant has the same value: the second page would always be empty):
    ///
    /// ```compile_fail,E0277
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
    /// # use autoxide_kernel::pagination::PageRequest;
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { #[record(primary_key)] id: uuid::Uuid, tenant_id: TenantKey }
    /// async fn list(read: &TenantRead<'_>, page: &PageRequest) {
    ///     let _ = read.find::<Note>().page_keyed(Note::TENANT_ID, |n| n.tenant_id.as_uuid(), page).await;
    /// }
    /// ```
    ///
    /// Control (one token differs, it compiles):
    ///
    /// ```no_run
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
    /// # use autoxide_kernel::pagination::PageRequest;
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { #[record(primary_key)] id: uuid::Uuid, tenant_id: TenantKey }
    /// async fn list(read: &TenantRead<'_>, page: &PageRequest) {
    ///     let _ = read.find::<Note>().page_keyed(Note::ID, |n| n.id, page).await;
    /// }
    /// ```
    pub async fn page_keyed<K: UuidKey>(
        mut self,
        key: Col<R, K>,
        key_of: impl Fn(&R) -> Uuid,
        request: &PageRequest,
    ) -> Result<Page<R>, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        // Hai nhánh của gợi ý tách lấy ra trước `settle` (nó sẽ gộp lại thành OR): câu đếm vẫn dùng OR. Câu có JOIN
        // (một dòng có thể ra nhiều lần: LIMIT của nhánh đếm cả dòng lặp), đã có ORDER BY / LIMIT, hay FROM đã thu hẹp
        // bởi chỉ mục chữ: giữ một câu có OR như trước.
        let plain_only = !self.joined.is_empty() || !self.left_joined.is_empty() || self.shaped;
        let split = if plain_only || self.narrowed { None } else { self.split.take() };
        self.settle();
        let plain = split.as_ref().map(|_| self.statement.clone());
        if let Some((a, keys)) = &split {
            self.statement
                .cond_where(sea_query::Condition::any().add(a.clone()).add(keys.condition()));
        }
        let total = self.total(request).await?;
        let backend = self.backend();
        let cursor = request.id_cursor()?;
        // Điều kiện con trỏ, thứ tự, và dư MỘT dòng để biết còn trang sau mà không cần câu đếm.
        let shape = |statement: &mut SelectStatement| {
            match (cursor, request.order()) {
                (None, _) => {}
                (Some(cursor), Order::Asc) => {
                    statement.cond_where(key.gt(K::from_uuid(cursor)).render(backend));
                }
                (Some(cursor), Order::Desc) => {
                    statement.cond_where(key.lt(K::from_uuid(cursor)).render(backend));
                }
            }
            let direction = match request.order() {
                Order::Asc => sea_query::Order::Asc,
                Order::Desc => sea_query::Order::Desc,
            };
            statement.order_by_expr(key.sq(), direction);
            statement.limit(u64::from(request.limit()) + 1);
        };
        let limit = request.limit() as usize;
        let mut rows = match (split, plain) {
            (Some(branches), Some(plain)) => {
                let tenant = self.tenant.map(tenant_filter::<R>);
                let statement = super::split::union::<R>(&plain, branches, tenant, &shape);
                let rows = read_rows(self.handle, &statement, self.within, R::read).await?;
                super::split::merge(rows, &key_of, request.order(), limit + 1)
            }
            _ => {
                let mut statement = self.statement;
                shape(&mut statement);
                read_rows(self.handle, &statement, self.within, R::read).await?
            }
        };
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = if has_more {
            rows.last().map(|row| crate::pagination::id_cursor(key_of(row), request.order()))
        } else {
            None
        };
        Ok(Page {
            data: rows,
            pagination: Pagination::new(request.limit(), next_cursor).with_total(total),
        })
    }

    /// One page ordered by the NOT NULL column `sort` first, then by the ID column `id` — for lists with a
    /// natural order (position, name, code; `NaturalOrderPageQuery`) or a chosen sort column
    /// (`SortChoicePageQuery`). `sort_of` reads the column's value from a row, for the next page's cursor. Same
    /// keyset rules as [`page`](Self::page); a cursor of another list or sort column is a 422 on `cursor`. Needs
    /// an index on the filter columns + `(sort, id)`. Text is ordered by the database's collation: SQLite and
    /// Postgres may order names differently, but within one database paging neither repeats nor skips a row.
    ///
    /// A nullable column does not compile (`Option<T>` is not a [`SortKey`]):
    ///
    /// ```compile_fail,E0277
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
    /// # use autoxide_kernel::pagination::PageRequest;
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { #[record(primary_key)] id: uuid::Uuid, tenant_id: TenantKey, title: Option<String> }
    /// async fn list(read: &TenantRead<'_>, page: &PageRequest) {
    ///     let _ = read.find::<Note>().page_by(Note::TITLE, |n| n.title.clone(), Note::ID, page).await;
    /// }
    /// ```
    ///
    /// Control (one token differs, it compiles):
    ///
    /// ```no_run
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
    /// # use autoxide_kernel::pagination::PageRequest;
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { #[record(primary_key)] id: uuid::Uuid, tenant_id: TenantKey, title: String }
    /// async fn list(read: &TenantRead<'_>, page: &PageRequest) {
    ///     let _ = read.find::<Note>().page_by(Note::TITLE, |n| n.title.clone(), Note::ID, page).await;
    /// }
    /// ```
    pub async fn page_by<T: SortKey>(
        self,
        sort: Col<R, T>,
        sort_of: impl Fn(&R) -> T,
        id: Col<R, Uuid>,
        request: &PageRequest,
    ) -> Result<Page<R>, Error>
    where
        R: HasId,
    {
        self.page_by_keyed(sort, sort_of, id, HasId::id, request).await
    }

    /// Like [`page_by`](Self::page_by), with another UUID column than `id` breaking ties (as
    /// [`page_keyed`](Self::page_keyed) is to [`page`](Self::page)): a table whose primary key is composite, e.g.
    /// `(tenant_id, org_id)` ordered by `position` then `org_id`, or `(tenant_id, code)` ordered by `code` with
    /// `tenant_id` as the (never deciding) tie-breaker. `key_of` reads the tie column from a row.
    pub async fn page_by_keyed<T: SortKey, K: TieKey>(
        mut self,
        sort: Col<R, T>,
        sort_of: impl Fn(&R) -> T,
        key: Col<R, K>,
        key_of: impl Fn(&R) -> Uuid,
        request: &PageRequest,
    ) -> Result<Page<R>, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.settle();
        let total = self.total(request).await?;
        let backend = self.backend();
        let mut statement = self.statement;
        let fits = |value: &SortValue| T::from_sort_value(value).is_some();
        if let Some((value, after_id)) = request.key_after(sort.name(), fits)? {
            let value = T::from_sort_value(&value).ok_or_else(|| {
                Error::internal("page cursor value checked a moment ago no longer fits")
            })?;
            let after_key = <K as TieKey>::from_uuid(after_id);
            // `col >= v AND (col > v OR id > id0)` như `Find::page_by` ở trên: cận trước cho database nhảy thẳng tới
            // điểm trong index (cột lọc, col, id) thay vì quét từ đầu phần lọc.
            let (bound, after, tie) = match request.order() {
                Order::Asc => (sort.gte(value.clone()), sort.gt(value), key.gt(after_key)),
                Order::Desc => (sort.lte(value.clone()), sort.lt(value), key.lt(after_key)),
            };
            statement.cond_where(bound.render(backend));
            statement.cond_where(
                sea_query::Condition::any().add(after.render(backend)).add(tie.render(backend)),
            );
        }
        let direction = match request.order() {
            Order::Asc => sea_query::Order::Asc,
            Order::Desc => sea_query::Order::Desc,
        };
        statement.order_by_expr(sort.sq(), direction.clone());
        statement.order_by_expr(key.sq(), direction);
        statement.limit(u64::from(request.limit()) + 1);
        let mut rows = read_rows(self.handle, &statement, self.within, R::read).await?;
        let limit = request.limit() as usize;
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = match (has_more, rows.last()) {
            (true, Some(row)) => Some(crate::pagination::key_cursor(
                sort.name(),
                sort_of(row).into_sort_value(),
                key_of(row),
                request.order(),
            )),
            _ => None,
        };
        Ok(Page {
            data: rows,
            pagination: Pagination::new(request.limit(), next_cursor).with_total(total),
        })
    }

    /// Like [`page`](Self::page), but splits rows into ranked tiers: every row matching `tiers[0]` comes first,
    /// then the rows matching `tiers[1]` (and no earlier tier)…; within a tier rows are ordered by ID. A row
    /// matching no tier is left out. For search where "exact accent match ranks before accent-insensitive match":
    /// the rank depends on what the user typed, so it cannot be a column. The cursor holds
    /// the tier and the last ID; a page runs at most `tiers.len()` queries.
    pub async fn page_tiers(
        mut self,
        tiers: &[Cond<R>],
        id: Col<R, Uuid>,
        request: &PageRequest,
    ) -> Result<Page<R>, Error>
    where
        R: HasId,
    {
        for tier in tiers {
            self.check(&tier.subs);
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        self.settle();
        let in_range = |value: &SortValue| match value {
            SortValue::Integer(tier) => usize::try_from(*tier).is_ok_and(|tier| tier < tiers.len()),
            _ => false,
        };
        let (start, after) = match request.key_after(TIER, in_range)? {
            None => (0, None),
            Some((SortValue::Integer(tier), after)) => {
                (usize::try_from(tier).unwrap_or_default(), Some(after))
            }
            Some(_) => {
                return Err(Error::internal("tier cursor checked a moment ago no longer fits"));
            }
        };
        let backend = self.backend();
        let total = if request.wants_total() {
            let mut counted = self.statement.clone();
            counted.cond_where(tiers.iter().fold(sea_query::Condition::any(), |any, tier| {
                any.add(tier.clone().render(backend))
            }));
            counted.clear_selects();
            counted.expr(sea_query::Expr::cust("COUNT(*)"));
            let rows = read_rows(self.handle, &counted, self.within, <(i64,)>::from_row).await?;
            Some(rows.first().map_or(0, |(n,)| u64::try_from(*n).unwrap_or_default()))
        } else {
            None
        };
        let direction = match request.order() {
            Order::Asc => sea_query::Order::Asc,
            Order::Desc => sea_query::Order::Desc,
        };
        let wanted = request.limit() as usize + 1;
        let mut rows: Vec<(usize, R)> = Vec::new();
        for (index, tier) in tiers.iter().enumerate().skip(start) {
            let mut condition = sea_query::Condition::all().add(tier.clone().render(backend));
            for earlier in &tiers[..index] {
                // "Không khớp tầng trước" là `CASE WHEN tầng THEN 1 ELSE 0 END = 0`, không phải `NOT tầng`: tầng trên cột
                // NULL cho NULL, `NOT NULL` vẫn là NULL — dòng rơi khỏi mọi tầng sau mà câu đếm vẫn đếm nó.
                let matched: sea_query::Expr =
                    sea_query::Expr::case(earlier.clone().render(backend), 1).finally(0).into();
                condition = condition.add(sea_query::ExprTrait::eq(matched, 0));
            }
            let mut statement = self.statement.clone();
            statement.cond_where(condition);
            if let (true, Some(after)) = (index == start, after) {
                let past = match request.order() {
                    Order::Asc => id.gt(after),
                    Order::Desc => id.lt(after),
                };
                statement.cond_where(past.render(backend));
            }
            statement.order_by_expr(id.sq(), direction.clone());
            statement.limit((wanted - rows.len()) as u64);
            let found = read_rows(self.handle, &statement, self.within, R::read).await?;
            rows.extend(found.into_iter().map(|row| (index, row)));
            if rows.len() >= wanted {
                break;
            }
        }
        let has_more = rows.len() >= wanted;
        rows.truncate(request.limit() as usize);
        let next_cursor = match (has_more, rows.last()) {
            (true, Some((tier, row))) => Some(crate::pagination::key_cursor(
                TIER,
                SortValue::Integer(i64::try_from(*tier).unwrap_or_default()),
                row.id(),
                request.order(),
            )),
            _ => None,
        };
        Ok(Page {
            data: rows.into_iter().map(|(_, row)| row).collect(),
            pagination: Pagination::new(request.limit(), next_cursor).with_total(total),
        })
    }

    // `count=true`: tổng số dòng khớp bộ lọc, bằng một câu đếm riêng.
    async fn total(&self, request: &PageRequest) -> Result<Option<u64>, Error> {
        if !request.wants_total() {
            return Ok(None);
        }
        let mut counted = self.statement.clone();
        counted.clear_selects();
        counted.expr(sea_query::Expr::cust("COUNT(*)"));
        let rows = read_rows(self.handle, &counted, self.within, <(i64,)>::from_row).await?;
        Ok(Some(rows.first().map_or(0, |(n,)| u64::try_from(*n).unwrap_or_default())))
    }
}

impl<'h, A: Access, R: Record> Find<'h, Tx<A>, R> {
    /// Exclusive row lock until the write transaction ends. Postgres: `FOR UPDATE`. SQLite: nothing more is
    /// needed — a write transaction (`BEGIN IMMEDIATE`) already holds the whole database. Only on a write
    /// transaction, and the locked query reads rows only (no `count`, `exists`, `select`, `page`), so both
    /// databases behave the same. Lock rows in the same order everywhere to avoid deadlocks.
    ///
    /// ```compile_fail,E0599
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
    /// fn lock(read: &TenantRead<'_>) { let _ = read.find::<Note>().for_update(); }
    /// ```
    ///
    /// ```compile_fail,E0599
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
    /// fn lock(tx: &TenantTx) { let _ = tx.find::<Note>().for_update().count(); }
    /// ```
    ///
    /// Control (one token differs from each, it compiles):
    ///
    /// ```no_run
    /// # use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
    /// #[derive(Record)]
    /// #[record(table = "kernel_doc_note", scope = tenant)]
    /// struct Note { id: uuid::Uuid, tenant_id: TenantKey }
    /// fn lock(tx: &TenantTx) { let _ = tx.find::<Note>().for_update().one(); }
    /// ```
    pub fn for_update(mut self) -> Locked<'h, A, R> {
        self.statement.lock(LockType::Update);
        Locked { find: self }
    }

    /// Shared row lock until the write transaction ends (Postgres `FOR SHARE`; SQLite as
    /// [`for_update`](Self::for_update)): several transactions may hold it, a writer of the row waits.
    pub fn for_share(mut self) -> Locked<'h, A, R> {
        self.statement.lock(LockType::Share);
        Locked { find: self }
    }
}

/// A `SELECT … FOR UPDATE / FOR SHARE` on a write transaction: reads rows only.
pub struct Locked<'h, A, R> {
    find: Find<'h, Tx<A>, R>,
}

impl<A: Access, R: Record> Locked<'_, A, R> {
    /// Adds a condition (AND).
    #[must_use]
    pub fn filter(mut self, condition: Cond<R>) -> Self {
        self.find = self.find.filter(condition);
        self
    }

    /// `ORDER BY column ASC` (lock in a fixed order).
    #[must_use]
    pub fn order_asc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.find = self.find.order_asc(column);
        self
    }

    /// At most `limit` rows.
    #[must_use]
    pub fn limit(mut self, limit: u64) -> Self {
        self.find = self.find.limit(limit);
        self
    }

    /// Every matching row, locked.
    pub async fn all(self) -> Result<Vec<R>, Error> {
        self.find.all().await
    }

    /// The first matching row, locked.
    pub async fn one(self) -> Result<Option<R>, Error> {
        self.find.one().await
    }
}

/// A record whose primary key is a UUID column `id` (every module table: UUIDv7 ids, data rule).
pub trait HasId: Record {
    /// The id of the row.
    fn id(&self) -> Uuid;
}

/// Whole rows plus extra columns ([`Find::with`]), read as `(R, Out)`.
#[non_exhaustive]
pub struct With<'h, H, R, Out> {
    find: Find<'h, H, R>,
    _marker: PhantomData<fn() -> Out>,
}

impl<H: Handle, R: Record, Out: FromRow> With<'_, H, R, Out> {
    /// `ORDER BY column ASC` (a column of `R`).
    #[must_use]
    pub fn order_asc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.find = self.find.order_asc(column);
        self
    }

    /// Runs it.
    pub async fn all(self) -> Result<Vec<(R, Out)>, Error> {
        if let Some(error) = self.find.error {
            return Err(error);
        }
        let offset = R::COLUMNS.len();
        read_rows(self.find.handle, &self.find.statement, self.find.within, |row| {
            Ok((R::read(row)?, Out::from_row_at(row, offset)?))
        })
        .await
    }
}

// Đọc mọi dòng của câu, có trần thời gian khi `within` có giá trị (`super::bounded`).
pub(super) async fn read_rows<H: Handle, T>(
    handle: &H,
    statement: &SelectStatement,
    within: Option<std::time::Duration>,
    read: impl Fn(&Row<'_>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let connection = handle.connection();
    let statement = connection.build(statement);
    let rows = match within {
        Some(limit) => connection.all_within(statement, limit).await?,
        None => connection.all(statement).await?,
    };
    rows.iter().map(|row| read(&Row(row))).collect()
}

// Điều kiện khách của bảng nối `S` (đặt trong `ON`): handle của một khách lọc `S` theo khách đó; handle mọi khách
// (`EveryTenant`) không có khách để lọc, nên buộc dòng của `S` cùng khách với dòng `A` nó nối vào — nối theo ID thôi
// thì dòng của khách khác trùng ID sẽ khớp.
fn same_tenant<H: Handle, A: Record, S: Record>(handle: &H) -> Option<sea_query::Expr>
where
    S::Scope: AcceptedBy<H::Access>,
{
    if let Some(tenant) = tenant_of_handle::<H, S>(handle) {
        return Some(tenant_filter::<S>(tenant));
    }
    (A::Scope::TENANT && S::Scope::TENANT)
        .then(|| sea_query::ExprTrait::eq(qualified::<S>("tenant_id"), qualified::<A>("tenant_id")))
}
