//! Aggregate reads: `select((…))` + `group_by`, `having`, order by an aggregate, the number of groups, and a
//! keyset page ranked by an aggregate (K1 of `docs/research/clusters-4-7.md`, D-20261130-grouped-aggregates).
//!
//! Every statement built here starts from a [`Find`] of the handle, so it carries the handle's tenant filter in
//! its `WHERE`; the count of groups wraps that same statement as a subquery, filter included. `HAVING` and the
//! ranked cursor only narrow the groups the filtered rows form.

use std::marker::PhantomData;

use sea_orm::sea_query::{self, Alias, ExprTrait as _, Query};
use uuid::Uuid;

use super::handle::Handle;
use super::query::{Find, read_rows};
use super::record::{Agg, Col, Expr, Record, Selectable, SubOrigin, Subs};
use super::value::{DbValue, FromRow, Row, SortKey};
use crate::error::Error;
use crate::pagination::{Order, Page, PageRequest, Pagination, SortValue, text_key_cursor};

/// A `select((…))` with optional `group_by`, read as tuples.
#[non_exhaustive]
pub struct Grouped<'h, H, R, Out> {
    find: Find<'h, H, R>,
    // Các biểu thức đã chọn, theo thứ tự: `group_by_expr` nhóm theo vị trí của biểu thức trong danh sách này.
    selected: Vec<sea_query::Expr>,
    // Cột đã `group_by`, có nhóm theo biểu thức không, và câu đã có ORDER BY / LIMIT chưa (cả từ `Find` trước
    // `select`): `page_ranked` kiểm trước khi chạy.
    grouped: Vec<&'static str>,
    by_expression: bool,
    shaped: bool,
    _marker: PhantomData<fn() -> Out>,
}

impl<'h, H, R, Out> Grouped<'h, H, R, Out> {
    pub(super) fn new(find: Find<'h, H, R>, selected: Vec<sea_query::Expr>) -> Self {
        Grouped {
            shaped: find.shaped,
            find,
            selected,
            grouped: Vec::new(),
            by_expression: false,
            _marker: PhantomData,
        }
    }
}

impl<H: Handle, R: Record, Out: FromRow> Grouped<'_, H, R, Out> {
    /// `GROUP BY column`.
    #[must_use]
    pub fn group_by<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.find.statement.add_group_by([column.expr().inner]);
        self.grouped.push(column.name());
        self
    }

    /// `GROUP BY expression`, for a group key that is not a plain column (e.g. a `COALESCE` of a nullable
    /// column). Select the same expression too, to read the key back: the group then refers to the selected item
    /// by its position, so both databases accept it even when the expression holds bound values (Postgres does
    /// not treat two copies of `COALESCE(x, $1)` and `COALESCE(x, $2)` as the same expression). A group keyed
    /// by an expression can be listed (`all`, `limit`), not paged with [`page_ranked`](Self::page_ranked), whose
    /// tie-breaker is a grouped column.
    #[must_use]
    pub fn group_by_expr<T: DbValue>(mut self, expression: Expr<R, T>) -> Self {
        self.find.check(&expression.subs);
        let grouped = match self.selected.iter().position(|item| *item == expression.inner) {
            // `GROUP BY 2`: số thứ tự (từ 1) của mục trong danh sách chọn — chuẩn SQL, SQLite và Postgres đều hiểu.
            Some(index) => sea_query::Expr::cust((index + 1).to_string()),
            None => expression.inner,
        };
        self.find.statement.add_group_by([grouped]);
        self.by_expression = true;
        self
    }

    /// `HAVING condition`: keeps the groups whose aggregates match (`sum(x).gt(0)`). Several calls add up (AND).
    #[must_use]
    pub fn having(mut self, condition: Having<R>) -> Self {
        self.find.check(&condition.subs);
        self.find.statement.cond_having(condition.inner);
        self
    }

    /// `ORDER BY column ASC`.
    #[must_use]
    pub fn order_asc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.find.statement.order_by_expr(column.expr().inner, sea_query::Order::Asc);
        self.shaped = true;
        self
    }

    /// `ORDER BY column DESC`.
    #[must_use]
    pub fn order_desc<T: DbValue>(mut self, column: Col<R, T>) -> Self {
        self.find.statement.order_by_expr(column.expr().inner, sea_query::Order::Desc);
        self.shaped = true;
        self
    }

    /// `ORDER BY aggregate ASC` (smallest total first). Add a group column after it so equal totals keep a
    /// stable order.
    #[must_use]
    pub fn order_by_agg_asc<T: DbValue>(self, aggregate: Agg<R, T>) -> Self {
        self.order_by_agg(aggregate, sea_query::Order::Asc)
    }

    /// `ORDER BY aggregate DESC` (largest total first). Add a group column after it so equal totals keep a
    /// stable order.
    #[must_use]
    pub fn order_by_agg_desc<T: DbValue>(self, aggregate: Agg<R, T>) -> Self {
        self.order_by_agg(aggregate, sea_query::Order::Desc)
    }

    fn order_by_agg<T>(mut self, aggregate: Agg<R, T>, direction: sea_query::Order) -> Self {
        self.find.check(&aggregate.subs);
        self.find.statement.order_by_expr(aggregate.inner, direction);
        self.shaped = true;
        self
    }

    /// At most `limit` groups (a "top N"). A list returned to a client is a page
    /// ([`page_ranked`](Self::page_ranked)), never a bare limit.
    #[must_use]
    pub fn limit(mut self, limit: u64) -> Self {
        self.find.statement.limit(limit);
        self.shaped = true;
        self
    }

    /// Every row.
    pub async fn all(self) -> Result<Vec<Out>, Error> {
        if let Some(error) = self.find.error {
            return Err(error);
        }
        read_rows(self.find.handle, &self.find.statement, self.find.within, Out::from_row).await
    }

    /// The number of groups (rows `all` would return without `limit`): `SELECT COUNT(*) FROM (<this query>)`.
    /// With `group_by`, 0 when no row matches. Without `group_by` the whole selection is one group, as in SQL: 1
    /// even on an empty table (`sum` reads 0), or 0 when `having` rejects it.
    pub async fn count_groups(self) -> Result<i64, Error> {
        if let Some(error) = self.find.error {
            return Err(error);
        }
        let groups = groups_count(&self.find.statement);
        let rows =
            read_rows(self.find.handle, &groups, self.find.within, <(i64,)>::from_row).await?;
        Ok(rows.first().map_or(0, |(n,)| *n))
    }

    /// One page of groups ranked by the aggregate `rank` (a `SUM`, a `COUNT`), ties broken by the group column
    /// `tie`. `order=asc` lists rank 1 first — the largest total first, equal totals by `tie` ascending;
    /// `order=desc` is the exact reverse (smallest first, `tie` descending). Same keyset rules as the rest of the
    /// API (`limit`, `cursor`, optional `total` — here the number of groups): the cursor carries the last total
    /// and group key, and the next page continues after it through `HAVING`, so the database returns at most
    /// `limit + 1` groups. The kernel adds `rank` and `tie` to the end of the selection to build the cursor; the
    /// rows read as `Out` all the same. A cursor of another ranking (another total, another `tie`, another
    /// `order`) is a 422 on `cursor`.
    ///
    /// The query must group by exactly one column ([`group_by`](Self::group_by)), and `tie` is that column — so
    /// it is unique per group; never `NULL` (`Option` does not compile). It must not already have an order or a
    /// limit, neither on the [`Find`](super::Find) before `select` nor here. Any of these mistakes is an internal
    /// error before anything runs. Bound values inside `rank` are part of the cursor's name: keep `rank` the same
    /// from page to page (put a time window or any value that comes with the request in `filter`, not in `rank`),
    /// or the next page's cursor is a 422. A total that changes while a client pages may move a group across
    /// the cursor: it can repeat or be skipped, as in any list ordered by a changing value.
    pub async fn page_ranked<K: GroupKey>(
        self,
        rank: Agg<R, i64>,
        tie: Col<R, K>,
        request: &PageRequest,
    ) -> Result<Page<Out>, Error> {
        let Grouped { mut find, selected, grouped, by_expression, shaped, .. } = self;
        find.check(&rank.subs);
        if let Some(error) = find.error {
            return Err(error);
        }
        if shaped {
            return Err(Error::internal(
                "page_ranked orders and limits the query itself: remove order_*/limit before it \
                 (on the find or on the grouped query)",
            ));
        }
        // Khoá phụ phải xác định đúng một nhóm: nhóm theo đúng MỘT cột, và đó là `tie`. Nhóm theo thêm cột hay biểu
        // thức thì hai nhóm có thể trùng (tổng, khoá) và con trỏ bỏ qua nhóm thứ hai.
        if by_expression || grouped.as_slice() != [tie.name()] {
            return Err(Error::internal(format!(
                "page_ranked breaks ties by `{}`: the query must group_by exactly that column, and nothing else",
                tie.name()
            )));
        }
        let most_first = request.order() == Order::Asc;
        let cursor_name = rank_cursor_name(&rank.inner, tie.name(), most_first);
        let after = request
            .text_key_after(&cursor_name)?
            .map(|key| parse_rank_key::<K>(&key))
            .transpose()?;
        let total = if request.wants_total() {
            let groups = groups_count(&find.statement);
            let rows = read_rows(find.handle, &groups, find.within, <(i64,)>::from_row).await?;
            Some(rows.first().map_or(0, |(n,)| u64::try_from(*n).unwrap_or_default()))
        } else {
            None
        };
        let mut statement = find.statement;
        // Tổng và khoá đọc ở cuối dòng (sau các mục của người gọi): `Out` đọc theo chỉ số từ 0, nên cột thêm không đổi
        // nó; số thứ tự của các mục cũ (cho `GROUP BY 2`) cũng giữ nguyên.
        let rank_at = selected.len();
        statement.expr(rank.inner.clone());
        statement.expr(tie.expr().inner);
        if let Some((count, key)) = after {
            // Nhiều trước: (tổng < n) hoặc (tổng = n và khoá > k); đảo chiều thì ngược lại.
            let total = || rank.inner.clone();
            let (beyond, tie_past) = if most_first {
                (total().lt(count), tie.gt(key))
            } else {
                (total().gt(count), tie.lt(key))
            };
            statement.cond_having(
                sea_query::Condition::any()
                    .add(beyond)
                    .add(sea_query::Condition::all().add(total().eq(count)).add(tie_past.inner)),
            );
        }
        let (rank_order, tie_order) = if most_first {
            (sea_query::Order::Desc, sea_query::Order::Asc)
        } else {
            (sea_query::Order::Asc, sea_query::Order::Desc)
        };
        statement.order_by_expr(rank.inner, rank_order);
        statement.order_by_expr(tie.expr().inner, tie_order);
        // Lấy dư MỘT nhóm để biết còn trang sau mà không cần câu đếm.
        statement.limit(u64::from(request.limit()) + 1);
        let read = |row: &Row<'_>| {
            Ok((Out::from_row(row)?, i64::read(row, rank_at)?, K::read(row, rank_at + 1)?))
        };
        let mut rows = read_rows(find.handle, &statement, find.within, read).await?;
        let limit = request.limit() as usize;
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = match (has_more, rows.last()) {
            (true, Some((_, total, key))) => {
                let key = serde_json::to_string(&(total, key.clone().into_cursor_value()))
                    .map_err(|error| Error::internal(format!("rank cursor: {error}")))?;
                Some(text_key_cursor(&cursor_name, &key))
            }
            _ => None,
        };
        let rows = rows.into_iter().map(|(row, _, _)| row).collect();
        Ok(Page {
            data: rows,
            pagination: Pagination::new(request.limit(), next_cursor).with_total(total),
        })
    }
}

// `SELECT COUNT(*) FROM (<câu nhóm, bỏ ORDER BY / LIMIT>) AS groups`: câu con giữ nguyên `WHERE` — có bộ lọc khách
// của handle — và `HAVING`, nên chỉ đếm nhóm của khách này.
fn groups_count(statement: &sea_query::SelectStatement) -> sea_query::SelectStatement {
    let mut groups = statement.clone();
    groups.clear_order_by();
    groups.reset_limit();
    Query::select()
        .expr(sea_query::Expr::cust("COUNT(*)"))
        .from_subquery(groups, Alias::new("groups"))
        .to_owned()
}

// Tên của con trỏ xếp hạng: cột khoá, chiều, và 8 byte đầu SHA-256 của biểu thức tổng — con trỏ của bảng xếp hạng
// khác (tổng khác, cùng khoá) hay của chiều ngược lại là 422, không nhảy sai chỗ. `Debug` của biểu thức sea-query là
// tất định trong một bản dựng; nâng sea-query có thể đổi nó, khi đó con trỏ cũ thành 422 (client đọc lại từ đầu).
fn rank_cursor_name(rank: &sea_query::Expr, tie: &str, most_first: bool) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(format!("{rank:?}").as_bytes());
    let short: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    let direction = if most_first { "asc" } else { "desc" };
    format!("rank:{tie}:{direction}:{short}")
}

// Khoá của con trỏ xếp hạng: JSON `[tổng, giá trị khoá]`. Con trỏ sửa tay (sai dạng, sai kiểu khoá) là 422 ở
// `cursor`, không bao giờ tới database (D-149).
fn parse_rank_key<K: GroupKey>(key: &str) -> Result<(i64, K), Error> {
    serde_json::from_str::<(i64, SortValue)>(key)
        .ok()
        // Khoá chữ có NUL (`\u0000` lồng trong JSON của con trỏ, lọt qua kiểm của `PageRequest`): Postgres lỗi 500,
        // SQLite thì không — coi như con trỏ hỏng (D-157).
        .filter(|(_, value)| !matches!(value, SortValue::Text(text) if text.contains('\0')))
        .and_then(|(count, value)| K::from_cursor_value(&value).map(|key| (count, key)))
        .ok_or_else(crate::pagination::wrong_cursor)
}

/// The type of the group column that breaks ties in [`Grouped::page_ranked`]: text, integers, timestamps and
/// UUIDs (never `Option`). Sealed.
pub trait GroupKey: DbValue + Clone + group_key::Sealed {
    #[doc(hidden)]
    fn into_cursor_value(self) -> SortValue;
    #[doc(hidden)]
    fn from_cursor_value(value: &SortValue) -> Option<Self>;
}

mod group_key {
    pub trait Sealed {}
    impl<T: super::SortKey> Sealed for T {}
    impl Sealed for uuid::Uuid {}
}

impl<T: SortKey> GroupKey for T {
    fn into_cursor_value(self) -> SortValue {
        self.into_sort_value()
    }
    fn from_cursor_value(value: &SortValue) -> Option<Self> {
        T::from_sort_value(value)
    }
}

impl GroupKey for Uuid {
    fn into_cursor_value(self) -> SortValue {
        SortValue::Text(self.to_string())
    }
    fn from_cursor_value(value: &SortValue) -> Option<Self> {
        match value {
            SortValue::Text(text) => Uuid::parse_str(text).ok(),
            _ => None,
        }
    }
}

/// A condition on the aggregates of a group, for [`Grouped::having`] (`sum(R::AMOUNT).gt(0)`). Combines like
/// [`Cond`](super::Cond): [`all`](Self::all), [`any`](Self::any), [`with`](Self::with) and `!`. A separate type
/// from `Cond`, so an aggregate never lands in `WHERE`.
pub struct Having<R> {
    inner: sea_query::Condition,
    subs: Subs,
    _marker: PhantomData<fn() -> R>,
}

impl<R> std::fmt::Debug for Having<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Having").finish_non_exhaustive()
    }
}

impl<R> Clone for Having<R> {
    fn clone(&self) -> Self {
        Having { inner: self.inner.clone(), subs: self.subs.clone(), _marker: PhantomData }
    }
}

impl<R> Having<R> {
    fn wrap(expr: sea_query::Expr, subs: Subs) -> Self {
        Having { inner: sea_query::Condition::all().add(expr), subs, _marker: PhantomData }
    }

    fn from_condition(inner: sea_query::Condition) -> Self {
        Having { inner, subs: Vec::new(), _marker: PhantomData }
    }

    /// Every condition added must hold; with none added, every group matches.
    pub fn all() -> Self {
        Having::from_condition(sea_query::Condition::all())
    }

    /// At least one condition added must hold; with none added, no group matches.
    pub fn any() -> Self {
        Having::from_condition(sea_query::Condition::any())
    }

    /// Adds `other` to the group (as AND under [`all`](Self::all), as OR under [`any`](Self::any)).
    #[must_use]
    pub fn with(mut self, other: Having<R>) -> Self {
        self.subs.extend(other.subs);
        Having { inner: self.inner.add(other.inner), subs: self.subs, _marker: PhantomData }
    }
}

/// `!condition`: the negation.
impl<R> std::ops::Not for Having<R> {
    type Output = Having<R>;
    fn not(self) -> Self {
        Having { inner: self.inner.not(), subs: self.subs, _marker: PhantomData }
    }
}

// So sánh một tổng với một giá trị, cho `HAVING`. `ExprTrait`: các phép `eq`, `gt`… của sea-query trên `Expr`.
impl<R: Record, T: DbValue> Agg<R, T> {
    fn compare(
        self,
        value: T,
        op: fn(sea_query::Expr, sea_query::Value) -> sea_query::Expr,
    ) -> Having<R> {
        Having::wrap(op(self.inner, value.into_value().0), self.subs)
    }

    /// `aggregate = value`.
    pub fn eq(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::eq)
    }

    /// `aggregate <> value`.
    pub fn ne(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::ne)
    }

    /// `aggregate > value`.
    pub fn gt(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::gt)
    }

    /// `aggregate >= value`.
    pub fn gte(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::gte)
    }

    /// `aggregate < value`.
    pub fn lt(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::lt)
    }

    /// `aggregate <= value`.
    pub fn lte(self, value: T) -> Having<R> {
        self.compare(value, sea_query::ExprTrait::lte)
    }
}

// Biểu thức (vd `COALESCE`) trong danh sách chọn, để đọc lại khoá của `group_by_expr`.
impl<R: Record, T: DbValue> Selectable<R> for Expr<R, T> {
    type Out = T;
    fn select_expr(self) -> (sea_query::Expr, Vec<SubOrigin>) {
        (self.inner, self.subs)
    }
}
