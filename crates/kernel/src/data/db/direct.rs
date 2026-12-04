//! A one-statement read run straight on sqlx, below SeaORM: the latest-state read on a Postgres write pool
//! (`handle::latest`) and the time-limited read (`bounded`). One way for both: values bound through `SqlxValues`
//! (the same bridge SeaORM uses inside), a Postgres read-only transaction opened with one `BEGIN READ ONLY`.
//!
//! Multi-statement read transactions (`Snapshot`, the fresh snapshot of a move) stay on SeaORM's
//! `DatabaseTransaction`: the handles of `db` run every query builder on it.

use std::sync::Arc;

use sea_orm::sqlx;
use sea_orm::{DbErr, RuntimeErr, Statement, Value, Values};
use sea_query_sqlx::SqlxValues;

// Câu mở transaction chỉ đọc của Postgres trong MỘT lượt khứ hồi (SeaORM 2 gửi `BEGIN` rồi `SET TRANSACTION
// READ ONLY` thành hai lượt).
pub(super) const BEGIN_READ_ONLY: &str = "BEGIN READ ONLY";

/// Opens a read-only transaction on a connection of `pool`, in one round trip.
pub(super) async fn begin_read_only(
    pool: &sqlx::PgPool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, DbErr> {
    pool.begin_with(BEGIN_READ_ONLY).await.map_err(sqlx_error)
}

/// The values of `statement` for sqlx. A `u64` over `i64::MAX` is an error here: the bridge would panic on it.
pub(super) fn values(statement: &Statement) -> Result<SqlxValues, DbErr> {
    let values = statement.values.clone().unwrap_or_else(|| Values(Vec::new()));
    // Cầu `SqlxValues` gọi `unwrap` khi đổi `u64` sang `i64` (cả SQLite lẫn Postgres): kiểm trước, trả lỗi.
    for value in &values.0 {
        if let Value::BigUnsigned(Some(number)) = value
            && i64::try_from(*number).is_err()
        {
            return Err(DbErr::Custom(format!(
                "{number} is over the largest value a database integer holds"
            )));
        }
    }
    Ok(SqlxValues(values))
}

/// A sqlx error as SeaORM's (as SeaORM converts it): the database code stays readable (`write::write_error`,
/// `bounded`).
pub(super) fn sqlx_error(error: sqlx::Error) -> DbErr {
    DbErr::Query(RuntimeErr::SqlxError(Arc::new(error)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_khong_dau_qua_i64_la_loi_khong_panic() {
        let statement = |value: u64| {
            crate::database::statement(sea_orm::DbBackend::Sqlite, "SELECT ?", vec![value.into()])
        };
        assert!(values(&statement(u64::MAX)).is_err());
        assert!(values(&statement(42)).is_ok());
    }
}
