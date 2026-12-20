//! Keyset paging of a hand-built `sea_query` select (the kernel's own tables have no SeaORM entity): the same
//! cursor, ordering and `count` as `Find::page` / `Find::page_by` of the `db` layer,
//! in the database. Crate-internal: modules page with their entities.

use sea_orm::sea_query::{Alias, Expr, ExprTrait, IntoColumnRef, Query, SelectStatement};
use sea_orm::{ConnectionTrait, QueryResult};
use uuid::Uuid;

use super::{Order, Page, PageRequest, Pagination, Position, wrong_cursor};
use crate::error::Error;

/// One page of `select` (filters only: no ordering, no row limit), ordered by the UUIDv7 column `id_column`.
/// `id_of` reads that ID from a row, for the next page's cursor.
pub(crate) async fn fetch_statement_page<K, C>(
    mut select: SelectStatement,
    id_column: K,
    id_of: impl Fn(&QueryResult) -> Result<Uuid, Error>,
    request: &PageRequest,
    connection: &C,
) -> Result<Page<QueryResult>, Error>
where
    K: IntoColumnRef + Clone,
    C: ConnectionTrait,
{
    let total = total_of_statement(&select, request, connection).await?;
    match (&request.position, request.order) {
        (None, _) => {}
        (Some(Position::Id(cursor)), Order::Asc) => {
            select.and_where(Expr::col(id_column.clone()).gt(*cursor));
        }
        (Some(Position::Id(cursor)), Order::Desc) => {
            select.and_where(Expr::col(id_column.clone()).lt(*cursor));
        }
        (Some(Position::Key(_)), _) => return Err(wrong_cursor()),
    }
    select.order_by(id_column, sql_order(request.order));
    let (rows, has_more) = rows_of(select, request, connection).await?;
    let next_cursor = match (has_more, rows.last()) {
        (true, Some(row)) => Some(super::id_cursor(id_of(row)?, request.order)),
        _ => None,
    };
    Ok(Page {
        data: rows,
        pagination: Pagination { limit: request.limit, next_cursor, total, resume_cursor: None },
    })
}

/// Converts every row of a page, keeping the page information; the first failing row fails the page.
pub(crate) fn try_map_page<T>(
    page: Page<QueryResult>,
    convert: impl Fn(&QueryResult) -> Result<T, Error>,
) -> Result<Page<T>, Error> {
    let data = page.data.iter().map(convert).collect::<Result<Vec<T>, Error>>()?;
    Ok(Page { data, pagination: page.pagination })
}

fn sql_order(order: Order) -> sea_orm::sea_query::Order {
    match order {
        Order::Asc => sea_orm::sea_query::Order::Asc,
        Order::Desc => sea_orm::sea_query::Order::Desc,
    }
}

async fn rows_of<C: ConnectionTrait>(
    mut select: SelectStatement,
    request: &PageRequest,
    connection: &C,
) -> Result<(Vec<QueryResult>, bool), Error> {
    // Lấy dư một dòng để biết còn trang sau mà không cần đếm.
    select.limit(u64::from(request.limit) + 1);
    let mut rows = connection.query_all(&select).await?;
    let limit = request.limit as usize;
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    Ok((rows, has_more))
}

/// `COUNT(*)` over `select` (filters only), when the client asks and this is the first page.
async fn total_of_statement<C: ConnectionTrait>(
    select: &SelectStatement,
    request: &PageRequest,
    connection: &C,
) -> Result<Option<u64>, Error> {
    if !request.wants_total() {
        return Ok(None);
    }
    let statement = Query::select()
        .expr(Expr::cust("COUNT(*)"))
        .from_subquery(select.clone(), Alias::new("counted"))
        .to_owned();
    let total: i64 = match connection.query_one(&statement).await? {
        Some(row) => row.try_get_by_index(0)?,
        None => 0,
    };
    Ok(Some(u64::try_from(total).unwrap_or_default()))
}

/// The page request, or one 422 with every problem of the filters (`problems`) and of the paging parameters
/// together.
pub(crate) fn with_filter_problems(
    mut problems: Vec<crate::error::FieldError>,
    page: Result<PageRequest, Error>,
) -> Result<PageRequest, Error> {
    match page {
        Ok(page) if problems.is_empty() => Ok(page),
        Ok(_) => Err(Error::validation(problems)),
        Err(error) if error.fields().is_empty() => Err(error),
        Err(error) => {
            problems.extend_from_slice(error.fields());
            Err(Error::validation(problems))
        }
    }
}

/// At most this many batches of [`MAX_LIMIT`](super::MAX_LIMIT) rows are read for one page of a filtered list
/// ([`fetch_statement_page_filtered`]), and again at most this many to count it.
pub(crate) const SCAN_BATCHES: usize = 10;

/// Like [`fetch_statement_page`], keeping only the rows `keep`
/// accepts — for a rule SQL cannot test (who may see a row depends on its permissions; push as much of the rule
/// as possible into `select` first). The rows are read in batches of [`MAX_LIMIT`](super::MAX_LIMIT) from the
/// cursor on, keyset in the database, at most [`SCAN_BATCHES`] batches per request:
///
/// - the page fills and one more kept row is found: `next_cursor` is the last row of the page;
/// - the list ends: no `next_cursor`;
/// - the scan budget runs out first: the rows found so far (maybe none) and a `next_cursor` at the LAST SCANNED
///   row, so the next request goes on from there. A page shorter than `limit`, even empty, with a `next_cursor`
///   is therefore normal for these lists: keep following the cursor until it is `null`.
///
/// The cursor is readable (the row's id), so the last scanned row's id reaches the caller even when `keep`
/// refused that row. Callers must therefore put the whole visibility rule into `select` and use `keep` only to
/// refine rows the caller may already know of (approvals: the same rule in SQL). Never pass a `select` that lets
/// through rows the caller must not learn about.
///
/// With `count=true` the first page also counts the kept rows while walking from the start, within the same
/// budget; `pagination.total` is left out when the list is longer than the budget.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_statement_page_filtered<C: ConnectionTrait>(
    select: SelectStatement,
    id_column: sea_orm::sea_query::ColumnRef,
    id_of: fn(&QueryResult) -> Result<Uuid, Error>,
    keep: impl Fn(&QueryResult) -> Result<bool, Error>,
    request: &PageRequest,
    connection: &C,
) -> Result<Page<QueryResult>, Error> {
    let walker =
        Walker { select: &select, id_column: &id_column, id_of, keep: &keep, order: request.order };
    let (found, resume, _) =
        walker.walk(request.position.clone(), Some(request.limit as usize), connection).await?;
    let next_cursor = resume.map(|id| super::id_cursor(id, request.order));
    let total = if request.wants_total() {
        let (_, resume, kept) = walker.walk(None, None, connection).await?;
        // Danh sách dài hơn ngân sách quét: không biết tổng, bỏ `total` thay vì báo sai.
        resume.is_none().then(|| u64::try_from(kept).unwrap_or(u64::MAX))
    } else {
        None
    };
    Ok(Page {
        data: found,
        pagination: Pagination { limit: request.limit, next_cursor, total, resume_cursor: None },
    })
}

/// What one walk over a filtered list needs.
struct Walker<'a, K> {
    select: &'a SelectStatement,
    id_column: &'a sea_orm::sea_query::ColumnRef,
    id_of: fn(&QueryResult) -> Result<Uuid, Error>,
    keep: &'a K,
    order: Order,
}

impl<K: Fn(&QueryResult) -> Result<bool, Error>> Walker<'_, K> {
    /// Reads batches from `start` on, at most [`SCAN_BATCHES`]. `wanted`: keep at most that many rows (`None`:
    /// keep none, only count). Returns the kept rows, where the next page starts (`None`: the list is over) and
    /// how many rows were kept in all (with `wanted: None`, the count).
    async fn walk<C: ConnectionTrait>(
        &self,
        start: Option<Position>,
        wanted: Option<usize>,
        connection: &C,
    ) -> Result<(Vec<QueryResult>, Option<Uuid>, usize), Error> {
        let mut found: Vec<QueryResult> = Vec::new();
        let mut kept = 0usize;
        let mut batch = PageRequest {
            limit: super::MAX_LIMIT,
            position: start,
            order: self.order,
            count: false,
            issued: None,
        };
        for _ in 0..SCAN_BATCHES {
            let rows = fetch_statement_page(
                self.select.clone(),
                self.id_column.clone(),
                self.id_of,
                &batch,
                connection,
            )
            .await?;
            let more = rows.pagination.next_cursor.is_some();
            let last = match rows.data.last() {
                Some(last) => Some((self.id_of)(last)?),
                None => None,
            };
            for row in rows.data {
                if !(self.keep)(&row)? {
                    continue;
                }
                kept += 1;
                if let Some(wanted) = wanted {
                    if found.len() == wanted {
                        // Trang đã đủ và còn một dòng được xem nữa: trang sau bắt đầu sau dòng cuối của trang.
                        let resume = match found.last() {
                            Some(row) => Some((self.id_of)(row)?),
                            None => None,
                        };
                        return Ok((found, resume, kept));
                    }
                    found.push(row);
                }
            }
            match last {
                Some(id) if more => batch.position = Some(Position::Id(id)),
                _ => return Ok((found, None, kept)),
            }
        }
        // Hết ngân sách quét: trang sau đi tiếp từ dòng cuối đã quét (có thể trả trang ngắn, kể cả rỗng). Dòng đó
        // đã qua bộ lọc quyền trong SQL của bên gọi, nên con trỏ không nêu dòng người gọi không được biết.
        let resume = match batch.position {
            Some(Position::Id(id)) => Some(id),
            _ => None,
        };
        Ok((found, resume, kept))
    }
}
