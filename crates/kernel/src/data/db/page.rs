//! Keyset pages of a [`Find`]: by ID, by a sort column then ID, and by ranked tiers.

use sea_orm::sea_query::{self, SelectStatement};
use uuid::Uuid;

use super::handle::Handle;
use super::query::{Find, HasId, read_rows};
use super::record::{Col, Cond, Keys, Record, tenant_filter};
use super::value::{FromRow, SortKey, TieKey, UuidKey};
use crate::error::Error;
use crate::pagination::{Order, Page, PageRequest, Pagination, SortValue};

/// The "column" name in the cursor of [`Find::page_tiers`].
const TIER: &str = "tier";

impl<H: Handle, R: Record> Find<'_, H, R> {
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
        let split = self.settle_split();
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
        let mut rows = match split {
            Some((plain, branches)) => {
                let tenant = self.tenant.map(tenant_filter::<R>);
                let statement = super::split::union::<R>(&plain, branches, tenant, &shape);
                let rows = read_rows(self.handle, &statement, self.within, R::read).await?;
                super::split::merge(rows, &key_of, request.order(), limit + 1)
            }
            None => {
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
        let split = self.settle_split();
        let total = self.total(request).await?;
        let backend = self.backend();
        let fits = |value: &SortValue| T::from_sort_value(value).is_some();
        let after = match request.key_after(sort.name(), fits)? {
            Some((value, after_id)) => Some((
                T::from_sort_value(&value).ok_or_else(|| {
                    Error::internal("page cursor value checked a moment ago no longer fits")
                })?,
                after_id,
            )),
            None => None,
        };
        let direction = match request.order() {
            Order::Asc => sea_query::Order::Asc,
            Order::Desc => sea_query::Order::Desc,
        };
        // Điều kiện con trỏ, thứ tự (cột sắp rồi cột phụ), và dư MỘT dòng để biết còn trang sau.
        let shape = |statement: &mut SelectStatement| {
            if let Some((value, after_id)) = after.clone() {
                let after_key = <K as TieKey>::from_uuid(after_id);
                // `col >= v AND (col > v OR id > id0)`: cận trước cho database nhảy thẳng tới điểm trong index (cột
                // lọc, col, id) thay vì quét từ đầu phần lọc.
                let (bound, after, tie) = match request.order() {
                    Order::Asc => (sort.gte(value.clone()), sort.gt(value), key.gt(after_key)),
                    Order::Desc => (sort.lte(value.clone()), sort.lt(value), key.lt(after_key)),
                };
                statement.cond_where(bound.render(backend));
                statement.cond_where(
                    sea_query::Condition::any().add(after.render(backend)).add(tie.render(backend)),
                );
            }
            statement.order_by_expr(sort.sq(), direction.clone());
            statement.order_by_expr(key.sq(), direction.clone());
            statement.limit(u64::from(request.limit()) + 1);
        };
        let limit = request.limit() as usize;
        let mut rows = match split {
            Some((plain, branches)) => {
                // Hai nhánh như `page_keyed`, nhưng gộp theo (cột sắp, cột phụ) phải theo đúng collation của database
                // (chữ: SQLite và Postgres sắp khác nhau, Rust cũng khác): database sắp lại hợp hai nhánh (tối đa
                // 2 × (limit + 1) dòng), ở đây chỉ bỏ dòng khớp cả hai nhánh, giữ bản đầu. Bỏ theo tập (giá trị sắp,
                // khoá) đã thấy, không theo dòng liền kề: collation coi hai chuỗi khác nhau là bằng (không phân biệt
                // hoa thường) thì hai bản của một dòng có thể không nằm liền nhau. Vài chục dòng: tìm tuyến tính đủ.
                let tenant = self.tenant.map(tenant_filter::<R>);
                let union = super::split::union::<R>(&plain, branches, tenant, &shape);
                let statement = super::split::ordered(union, &[sort.name(), key.name()], direction);
                let rows = read_rows(self.handle, &statement, self.within, R::read).await?;
                let mut seen: Vec<(SortValue, Uuid)> = Vec::with_capacity(rows.len());
                let mut kept = Vec::with_capacity(limit + 1);
                for row in rows {
                    let identity = (sort_of(&row).into_sort_value(), key_of(&row));
                    if !seen.contains(&identity) {
                        seen.push(identity);
                        kept.push(row);
                    }
                }
                kept.truncate(limit + 1);
                kept
            }
            None => {
                let mut statement = self.statement;
                shape(&mut statement);
                read_rows(self.handle, &statement, self.within, R::read).await?
            }
        };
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

    // `settle` cho một trang. Trả về câu chưa có điều kiện tách và hai nhánh của gợi ý tách (`Cond::either`) khi trang
    // chạy được hai nhánh; `self.statement` (câu đếm, đường một câu) vẫn mang `(a OR id IN (khoá))`. Câu có JOIN (một
    // dòng có thể ra nhiều lần: LIMIT của nhánh đếm cả dòng lặp), đã có ORDER BY / LIMIT, hay FROM đã thu hẹp bởi chỉ
    // mục chữ: không tách, giữ một câu có OR.
    fn settle_split(&mut self) -> Option<(SelectStatement, (sea_query::Condition, Keys))> {
        let plain_only = !self.joined.is_empty() || !self.left_joined.is_empty() || self.shaped;
        let split = if plain_only || self.narrowed { None } else { self.split.take() };
        self.settle();
        let (a, keys) = split?;
        let plain = self.statement.clone();
        self.statement.cond_where(sea_query::Condition::any().add(a.clone()).add(keys.condition()));
        Some((plain, (a, keys)))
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
