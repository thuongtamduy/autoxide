//! Pages of a SeaORM `Select` on a raw connection: the kernel's own lists that are not on the `db` layer yet.
//! Kernel-only — a module pages through `db` (`Find::page`, `page_by`, `page_tiers`).

use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, IdenStatic, QueryFilter, QueryOrder,
    QuerySelect, Select,
};
use uuid::Uuid;

use super::{KeyCursor, Order, Page, PageRequest, Pagination, Position, SortValue, wrong_cursor};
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

/// Like [`fetch_page`], but ordered by column `sort_column` first, then by ID (so two rows with the same
/// value still have a fixed order).
///
/// - `sort_value`: that column's value for a row, to compute the next page's cursor.
/// - `sort_column` must be `NOT NULL` (a `NULL` would make rows disappear from the pages, and the two
///   databases place `NULL` differently): a nullable column is refused with an internal error. The check
///   reads the entity definition, where SeaORM marks a column nullable when its field type is written
///   `Option<…>` or it has `#[sea_orm(nullable)]`; a field written `std::option::Option<…>` slips through.
/// - Needs an index on the filter columns + `(sort_column, id)` to be fast.
/// - Text is ordered by the database's collation, so SQLite and Postgres may order names differently;
///   within one database the order is stable and paging neither repeats nor skips a row.
pub async fn fetch_page_by<E, C>(
    select: Select<E>,
    sort_column: E::Column,
    sort_value: impl Fn(&E::Model) -> SortValue,
    id_column: E::Column,
    id_of: impl Fn(&E::Model) -> Uuid,
    request: &PageRequest,
    connection: &C,
) -> Result<Page<E::Model>, Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    if sort_column.def().is_null() {
        return Err(Error::internal(format!(
            "list sorted by nullable column `{}`: a sort column must be NOT NULL",
            sort_column.as_str()
        )));
    }
    let total = total_of(&select, request, connection).await?;
    let column_name = sort_column.as_str();
    let select = match &request.position {
        None => select,
        Some(Position::Key(cursor))
            if cursor.column == column_name && fits(&sort_column, &cursor.value) =>
        {
            let value = sea_orm::Value::from(cursor.value.clone());
            // `col >= v AND (col > v OR id > id0)`: cận `col >= v` cho database nhảy thẳng tới điểm trong
            // index (cột lọc, col, id); chỉ `col > v OR (col = v AND id > id0)` thì database quét từ đầu
            // phần lọc và lọc từng dòng — trang sâu chậm như OFFSET (đo bằng EXPLAIN).
            let (bound, after, tie) = match request.order {
                Order::Asc => {
                    (sort_column.gte(value.clone()), sort_column.gt(value), id_column.gt(cursor.id))
                }
                Order::Desc => {
                    (sort_column.lte(value.clone()), sort_column.lt(value), id_column.lt(cursor.id))
                }
            };
            select.filter(bound).filter(Condition::any().add(after).add(tie))
        }
        Some(_) => return Err(wrong_cursor()),
    };
    let select = match request.order {
        Order::Asc => select.order_by_asc(sort_column).order_by_asc(id_column),
        Order::Desc => select.order_by_desc(sort_column).order_by_desc(id_column),
    };
    let (rows, has_more) = fetch_rows(select, request, connection).await?;
    let next_cursor = has_more.then(|| rows.last()).flatten().map(|row| {
        KeyCursor { column: column_name.to_owned(), value: sort_value(row), id: id_of(row) }
            .encode()
    });

    Ok(Page { data: rows, pagination: Pagination { limit: request.limit, next_cursor, total } })
}

/// The "column" name in the cursor of [`fetch_page_tiers`].
const TIER: &str = "tier";

/// Like [`fetch_page`], but splits rows into ranked tiers: every row matching `tiers[0]` comes first,
/// then the rows matching `tiers[1]` (and not the earlier tier)... Within each tier rows are ordered by ID
/// as in [`fetch_page`]; a row matching no tier is dropped. Used for search where "exact accent match ranks
/// before accent-insensitive match": the rank depends on what the user typed, so it cannot be stored
/// as a column.
///
/// The cursor carries the tier and the ID of the last row. A page runs at most `tiers.len()` queries, each
/// using the index of the shared filter as in [`fetch_page`].
pub async fn fetch_page_tiers<E, C>(
    select: Select<E>,
    tiers: &[Condition],
    id_column: E::Column,
    id_of: impl Fn(&E::Model) -> Uuid,
    request: &PageRequest,
    connection: &C,
) -> Result<Page<E::Model>, Error>
where
    E: EntityTrait,
    C: ConnectionTrait,
{
    let (start, after) = match &request.position {
        None => (0, None),
        Some(Position::Key(KeyCursor { column, value: SortValue::Integer(tier), id }))
            if column == TIER && usize::try_from(*tier).is_ok_and(|tier| tier < tiers.len()) =>
        {
            (usize::try_from(*tier).unwrap_or_default(), Some(*id))
        }
        Some(_) => return Err(wrong_cursor()),
    };
    let total = if request.wants_total() {
        let any = tiers.iter().fold(Condition::any(), |any, tier| any.add(tier.clone()));
        Some(count_rows(select.clone().filter(any), connection).await?)
    } else {
        None
    };
    let wanted = request.limit as usize + 1;
    let mut rows: Vec<(usize, E::Model)> = Vec::new();
    for tier in start..tiers.len() {
        let mut condition = Condition::all().add(tiers[tier].clone());
        for earlier in &tiers[..tier] {
            condition = condition.add(earlier.clone().not());
        }
        let mut page = select.clone().filter(condition);
        if let (true, Some(id)) = (tier == start, after) {
            page = match request.order {
                Order::Asc => page.filter(id_column.gt(id)),
                Order::Desc => page.filter(id_column.lt(id)),
            };
        }
        let page = match request.order {
            Order::Asc => page.order_by_asc(id_column),
            Order::Desc => page.order_by_desc(id_column),
        };
        let missing = (wanted - rows.len()) as u64;
        let found = page.limit(missing).all(connection).await?;
        rows.extend(found.into_iter().map(|row| (tier, row)));
        if rows.len() >= wanted {
            break;
        }
    }
    let has_more = rows.len() >= wanted;
    rows.truncate(request.limit as usize);
    let next_cursor = has_more.then(|| rows.last()).flatten().map(|(tier, row)| {
        KeyCursor {
            column: TIER.to_owned(),
            value: SortValue::Integer(i64::try_from(*tier).unwrap_or_default()),
            id: id_of(row),
        }
        .encode()
    });
    Ok(Page {
        data: rows.into_iter().map(|(_, row)| row).collect(),
        pagination: Pagination { limit: request.limit, next_cursor, total },
    })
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

/// Whether the value in the cursor has the column's right type. The cursor comes back from the client, so
/// it may have been tampered with: comparing text with a numeric column makes Postgres fail (500) but not
/// SQLite, so check first so both return `invalid_cursor`.
fn fits<C: ColumnTrait>(column: &C, value: &SortValue) -> bool {
    use sea_orm::ColumnType;
    match column.def().get_column_type() {
        ColumnType::TinyInteger
        | ColumnType::SmallInteger
        | ColumnType::Integer
        | ColumnType::BigInteger
        | ColumnType::TinyUnsigned
        | ColumnType::SmallUnsigned
        | ColumnType::Unsigned
        | ColumnType::BigUnsigned => matches!(value, SortValue::Integer(_)),
        ColumnType::Char(_) | ColumnType::String(_) | ColumnType::Text => {
            matches!(value, SortValue::Text(_))
        }
        ColumnType::DateTime | ColumnType::Timestamp | ColumnType::TimestampWithTimeZone => {
            matches!(value, SortValue::Time(_))
        }
        // Kiểu khác không dùng để sắp; nếu có thì để database phán.
        _ => true,
    }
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
