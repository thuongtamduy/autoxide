//! Where `NULL` goes in an `ORDER BY`.
//!
//! The databases disagree when the statement does not say: SQLite treats `NULL` as the smallest value, Postgres
//! as the greatest. The kernel has one rule, the one Postgres indexes are stored in: `NULL` is the greatest —
//! last in ascending order, first in descending order — and writes it into the SQL of every nullable column.

use sea_orm::sea_query::{self, NullOrdering, SelectStatement};

use super::record::{Col, Record};
use super::value::DbValue;

/// `ORDER BY column direction [NULLS nulls]`. `present`: columns the query's own filters already keep free of `NULL`.
///
/// The clause is left out when no row can be `NULL`: a column the record declares without `Option`, or one in
/// `present`. SQLite reads a clause it does not need as another order than the index's and sorts in a temporary
/// B-tree (`GROUP BY x ORDER BY x NULLS LAST LIMIT n` then reads every group instead of the first `n`).
pub(super) fn by_column<R: Record, T: DbValue>(
    statement: &mut SelectStatement,
    column: Col<R, T>,
    direction: sea_query::Order,
    nulls: NullOrdering,
    present: &[&'static str],
) {
    let name = column.name();
    if nullable::<R>(name) && !present.contains(&name) {
        statement.order_by_expr_with_nulls(column.sq(), direction, nulls);
    } else {
        statement.order_by_expr(column.sq(), direction);
    }
}

/// Whether record `R` declares `column` as an `Option`. An unknown name counts as nullable.
pub(super) fn nullable<R: Record>(column: &str) -> bool {
    R::COLUMNS
        .iter()
        .position(|name| *name == column)
        .and_then(|index| R::NULLABLE.get(index).copied())
        .unwrap_or(true)
}
