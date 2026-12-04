//! Pages of a SeaORM `Select` on a raw connection: the kernel's own lists that are not on the `db` layer yet.
//! Kernel-only — a module pages through `db` (`Find::page`, `page_by`, `page_tiers`). Left: `ops/shares.rs`,
//! `tenancy/exports.rs`.

use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Select,
};
use uuid::Uuid;

use super::{Order, Page, PageRequest, Pagination, Position, wrong_cursor};
use crate::error::Error;

/// Fetches one page of `select`, ordered by the ID column.
///
/// - `id_column`: the table's primary key column (UUIDv7).
/// - `id_of`: gets the ID from a row, to compute the next page's cursor.
/// - `select` may already carry filter conditions; it must NOT already carry an ordering or a row
///   limit.
pub async fn fetch_page<E, C>(
    select: Select<E>,
    id_column: E::Column,
    id_of: impl Fn(&E::Model) -> Uuid,
    request: &PageRequest,
    connection: &C,
) -> Result<Page<E::Model>, Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    let total = total_of(&select, request, connection).await?;
    let select = match (&request.position, request.order) {
        (None, _) => select,
        (Some(Position::Id(cursor)), Order::Asc) => select.filter(id_column.gt(*cursor)),
        (Some(Position::Id(cursor)), Order::Desc) => select.filter(id_column.lt(*cursor)),
        (Some(Position::Key(_)), _) => return Err(wrong_cursor()),
    };
    let select = match request.order {
        Order::Asc => select.order_by_asc(id_column),
        Order::Desc => select.order_by_desc(id_column),
    };
    let (rows, has_more) = fetch_rows(select, request, connection).await?;
    let next_cursor = if has_more { rows.last().map(|row| id_of(row).to_string()) } else { None };

    Ok(Page { data: rows, pagination: Pagination { limit: request.limit, next_cursor, total } })
}

/// Total number of rows of `select` (filters only, no cursor) when the client asks and this is the first page.
pub async fn total_of<E, C>(
    select: &Select<E>,
    request: &PageRequest,
    connection: &C,
) -> Result<Option<u64>, Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    if !request.wants_total() {
        return Ok(None);
    }
    Ok(Some(count_rows(select.clone(), connection).await?))
}

/// `SELECT COUNT(*)` wrapped around the `select` query (keeping every filter and join). Built by hand
/// instead of `PaginatorTrait::count` so the paging functions do not need an extra `Sync` bound on the row
/// type.
async fn count_rows<E, C>(select: Select<E>, connection: &C) -> Result<u64, Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    use sea_orm::QueryTrait as _;
    use sea_orm::sea_query::{Alias, Expr, Query};
    let statement = Query::select()
        .expr(Expr::cust("COUNT(*)"))
        .from_subquery(select.into_query(), Alias::new("counted"))
        .to_owned();
    let total: i64 = match connection.query_one(&statement).await? {
        Some(row) => row.try_get_by_index(0)?,
        None => 0,
    };
    Ok(u64::try_from(total).unwrap_or_default())
}

/// Reads at most `limit` rows, and also learns whether more rows follow.
async fn fetch_rows<E, C>(
    select: Select<E>,
    request: &PageRequest,
    connection: &C,
) -> Result<(Vec<E::Model>, bool), Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    // Lấy dư MỘT dòng để biết còn trang sau hay không mà không cần câu lệnh đếm.
    let mut rows = select.limit(u64::from(request.limit) + 1).all(connection).await?;
    let limit = request.limit as usize;
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    Ok((rows, has_more))
}
