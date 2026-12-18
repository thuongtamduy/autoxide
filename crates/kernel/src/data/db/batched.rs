//! Deleting the rows that match a condition, a bounded batch per statement: the retention clean-ups (finished jobs,
//! the request log, one-time tokens, limiter keys, event deliveries) all delete this way, so no single statement
//! deletes a huge table.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};

use crate::error::Error;

/// Rows deleted per statement of [`delete_in_batches`] (3 in the kernel's unit tests, so a few rows span batches).
pub(crate) const DELETE_BATCH: u64 = if cfg!(test) { 3 } else { 1000 };

/// Deletes the rows of `table` matching `condition`, at most `DELETE_BATCH` rows per statement
/// (`DELETE … WHERE (key) IN (SELECT key … WHERE condition LIMIT n)`, the same SQL on Postgres and SQLite ≥ 3.15),
/// until a statement deletes fewer. `key`: the primary key columns (one or more). Returns the number of rows deleted.
///
/// Each statement on a pool connection commits on its own: between two batches another writer gets the database —
/// on SQLite, the single writer is never held for the whole clean-up. Inside a transaction the batches only keep each
/// statement small; the lock lasts until the transaction ends.
pub(crate) async fn delete_in_batches<C: ConnectionTrait>(
    connection: &C,
    table: &str,
    key: &[&str],
    condition: Condition,
) -> Result<u64, Error> {
    let mut deleted = 0;
    loop {
        let batch = Query::select()
            .columns(key.iter().map(|column| Alias::new(*column)))
            .from(Alias::new(table))
            .cond_where(condition.clone())
            .limit(DELETE_BATCH)
            .to_owned();
        let target = match key {
            [one] => Expr::col(Alias::new(*one)).in_subquery(batch),
            many => Expr::tuple(many.iter().map(|column| Expr::col(Alias::new(*column))))
                .in_subquery(batch),
        };
        // Điều kiện lặp lại ở câu ngoài: dòng được ghi lại (Postgres, ghi đồng thời) sau khi câu con chọn lô mà không
        // còn khớp thì không bị xoá.
        let delete = Query::delete()
            .from_table(Alias::new(table))
            .and_where(target)
            .cond_where(condition.clone())
            .to_owned();
        let count = connection.execute(&delete).await?.rows_affected();
        deleted += count;
        if count < DELETE_BATCH {
            return Ok(deleted);
        }
        // Nhường lượt giữa hai lô: người ghi khác đang chờ kết nối (SQLite chỉ có một) lấy được trước lô kế.
        tokio::task::yield_now().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Xoá theo lô `DELETE_BATCH` (3 trong test) tới khi hết, với khoá một cột và khoá hai cột; dòng không khớp còn
    // nguyên; mỗi lô một câu.
    #[tokio::test]
    async fn xoa_theo_lo_toi_khi_het_khoa_mot_va_hai_cot() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = crate::database::Database::connect(&reader.finish(config).unwrap().0)
                .await
                .unwrap();
            let mut observed = database.clone();
            // Thứ tự ngược lời dặn của `observe_statements` là cố ý: `database` (bản trước) không đếm câu đọc lại.
            let deletes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = deletes.clone();
            observed.observe_statements(std::sync::Arc::new(move |sql: &str| {
                if sql.starts_with("DELETE") {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }));
            let write = observed.write();
            for sql in [
                "CREATE TABLE tbatch_one (id INTEGER PRIMARY KEY, n INTEGER NOT NULL)",
                "CREATE TABLE tbatch_two (a INTEGER NOT NULL, b TEXT NOT NULL, n INTEGER NOT NULL, PRIMARY KEY (a, b))",
            ] {
                write.execute_unprepared(sql).await.unwrap();
            }
            for n in 0..10 {
                write
                    .execute_unprepared(&format!("INSERT INTO tbatch_one (id, n) VALUES ({n}, {n})"))
                    .await
                    .unwrap();
                write
                    .execute_unprepared(&format!(
                        "INSERT INTO tbatch_two (a, b, n) VALUES ({}, 'k{n}', {n})",
                        n % 2
                    ))
                    .await
                    .unwrap();
            }
            let below = |limit: i32| Condition::all().add(Expr::col(Alias::new("n")).lt(limit));

            // 7 dòng khớp, lô 3: ba câu (3 + 3 + 1).
            assert_eq!(delete_in_batches(write, "tbatch_one", &["id"], below(7)).await.unwrap(), 7);
            assert_eq!(deletes.swap(0, std::sync::atomic::Ordering::SeqCst), 3);
            // 6 dòng khớp: câu thứ ba xoá 0 dòng rồi dừng.
            let two = delete_in_batches(write, "tbatch_two", &["a", "b"], below(6)).await.unwrap();
            assert_eq!(two, 6);
            assert_eq!(deletes.swap(0, std::sync::atomic::Ordering::SeqCst), 3);

            let database = &database;
            let left = |table: &'static str| async move {
                let sql = format!("SELECT COUNT(*) AS c FROM {table}");
                let backend = database.write().get_database_backend();
                let row = database.write().query_one_raw(crate::database::statement(
                    backend,
                    &sql,
                    Vec::<sea_orm::Value>::new(),
                ));
                row.await.unwrap().unwrap().try_get::<i64>("", "c").unwrap()
            };
            assert_eq!(left("tbatch_one").await, 3);
            assert_eq!(left("tbatch_two").await, 4);
        })
        .await
        .unwrap();
    }
}
