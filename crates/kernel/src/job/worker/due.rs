// Tìm các khách có job tới hạn cho lượt chia chỗ công bằng. Tách khỏi `worker.rs` theo trách nhiệm.
//
// Vì sao không còn `SELECT DISTINCT tenant_id … WHERE <tới hạn>`: câu đó phải đọc HẾT các job tới hạn mỗi lượt claim.
// Đo (100k job tới hạn của một khách + 100k job đã xong, Postgres 16): ~19 ms mỗi lượt, tăng theo backlog. Câu dưới đây
// "nhảy" theo index `<bảng>_tenant_pending_idx` (`tenant_id` đứng đầu): mỗi bước một lần dò index tìm khách kế tiếp
// có job tới hạn, nên chi phí theo số khách chứ không theo số job (cùng dữ liệu: 0,27 ms). Postgres không
// tự "nhảy" như vậy cho `DISTINCT` (skip scan từ bản 18 chỉ lo điều kiện ở cột sau), SQLite cũng không, nên tự viết
// bằng CTE đệ quy. Số đo và lý do: `docs/DECISIONS.md`, mục Job queue.

use crate::time::Timestamp;
use sea_orm::{ConnectionTrait as _, DbBackend, Value};

use super::MAX_TENANTS_PER_ROUND;
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;

/// Tenants that have due jobs in table `table` (at most [`MAX_TENANTS_PER_ROUND`]), in `tenant_id` order.
pub(super) async fn due_tenants(
    database: &Database,
    table: &str,
    now: Timestamp,
    kinds: Option<&[&'static str]>,
) -> Result<Vec<TenantId>, Error> {
    // Không loại job nào được chạy: khỏi đi qua các khách.
    if kinds.is_some_and(<[_]>::is_empty) {
        return Ok(Vec::new());
    }
    let connection = database.write();
    // tenant-scope: worker chia chỗ chạy giữa MỌI khách của database; chỉ đọc `tenant_id`, việc của từng khách sau
    // đó claim trong đúng khách đó.
    let rows = connection
        .query_all_raw(statement(connection.get_database_backend(), table, now, kinds))
        .await?;
    let mut tenants = rows
        .iter()
        .map(|row| Ok(TenantId::from_uuid(row.try_get("", "tenant_id")?)))
        .collect::<Result<Vec<_>, Error>>()?;
    // CTE đệ quy trả theo thứ tự bước nhảy (tăng dần), nhưng SQL không hứa thứ tự khi thiếu `ORDER BY` — mà `ORDER BY`
    // ở câu ngoài buộc Postgres đi hết mọi khách trước khi sắp, mất `LIMIT` sớm. Sắp lại ở đây (≤ 256 phần tử): xoay
    // vòng của worker cần thứ tự ổn định.
    tenants.sort();
    Ok(tenants)
}

/// The skip-scan statement of [`due_tenants`].
fn statement(
    backend: DbBackend,
    table: &str,
    now: Timestamp,
    kinds: Option<&[&'static str]>,
) -> sea_orm::Statement {
    // Tham số đánh số tường minh (`$1` Postgres, `?1` SQLite) để dùng lại `now` nhiều lần.
    let mark = |number: usize| match backend {
        DbBackend::Postgres => format!("${number}"),
        _ => format!("?{number}"),
    };
    let now_mark = mark(1);
    // SQLite chưa có thống kê (`ANALYZE`) thì chọn index `pending_sweep` cho bước nhảy và mỗi bước phải sắp lại (đo:
    // 2,5 giây với 1k khách); `INDEXED BY` giữ đúng index. Postgres không có cú pháp này và tự chọn đúng.
    let hint = match backend {
        DbBackend::Postgres => String::new(),
        _ => format!(" INDEXED BY \"{table}_tenant_pending_idx\""),
    };
    let mut values: Vec<Value> = vec![now.into()];
    let mut kind_filter = String::new();
    if let Some(kinds) = kinds {
        // `due_tenants` đã trả rỗng cho danh sách rỗng; `IN ()` không hợp lệ nên vẫn chặn ở đây.
        if kinds.is_empty() {
            kind_filter.push_str(" AND 1 = 0");
        } else {
            let marks: Vec<String> = (0..kinds.len()).map(|index| mark(index + 2)).collect();
            kind_filter = format!(" AND \"j\".\"kind\" IN ({})", marks.join(", "));
            values.extend(kinds.iter().map(|kind| Value::from(*kind)));
        }
    }
    // Bước nhảy chỉ dùng cột có trong index (chưa xong, chưa hỏng, tới giờ), Postgres đọc thẳng index không cần bảng.
    // Điều kiện đầy đủ của "tới lượt" (`claim::pending_of`: còn lượt thử, không ai đang giữ, đúng loại) kiểm ở bước
    // dò riêng cho từng khách — một lần dò index theo `tenant_id = …`.
    let unfinished_due = format!(
        "\"j\".\"completed_at\" IS NULL AND \"j\".\"failed_at\" IS NULL AND \"j\".\"run_at\" <= {now_mark}"
    );
    let sql = format!(
        "WITH RECURSIVE \"walk\"(\"tenant_id\") AS (\
         SELECT (SELECT \"j\".\"tenant_id\" FROM \"{table}\" AS \"j\"{hint} WHERE {unfinished_due} \
         ORDER BY \"j\".\"tenant_id\" LIMIT 1) \
         UNION ALL \
         SELECT (SELECT \"j\".\"tenant_id\" FROM \"{table}\" AS \"j\"{hint} WHERE {unfinished_due} \
         AND \"j\".\"tenant_id\" > \"walk\".\"tenant_id\" ORDER BY \"j\".\"tenant_id\" LIMIT 1) \
         FROM \"walk\" WHERE \"walk\".\"tenant_id\" IS NOT NULL) \
         SELECT \"walk\".\"tenant_id\" AS \"tenant_id\" FROM \"walk\" WHERE \"walk\".\"tenant_id\" IS NOT NULL \
         AND (SELECT 1 FROM \"{table}\" AS \"j\"{hint} WHERE \"j\".\"tenant_id\" = \"walk\".\"tenant_id\" \
         AND {unfinished_due} AND \"j\".\"attempts\" < \"j\".\"max_attempts\" \
         AND (\"j\".\"claimed_until\" IS NULL OR \"j\".\"claimed_until\" < {now_mark}){kind_filter} LIMIT 1) \
         IS NOT NULL LIMIT {MAX_TENANTS_PER_ROUND}"
    );
    crate::database::statement(backend, sql, values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
    use crate::migration::{Migrator, ModuleMigrations};
    use autoxide_testkit::TestDatabase;
    use jiff::SignedDuration;
    use sea_orm::sea_query::{Alias, Query};
    use uuid::Uuid;

    const TABLE: &str = "kernel_jobs";

    async fn migrated(url: &str) -> Database {
        let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
        let mut reader = ConfigReader::new(&source);
        let config = DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let migrations = crate::ops::builtin::migrations();
        Migrator::new(vec![ModuleMigrations::new("kernel", migrations)])
            .unwrap()
            .up(&database)
            .await
            .unwrap();
        database
    }

    // Một dòng job của khách `tenant`: tới hạn lúc `run_at`, các cột trạng thái tuỳ ca.
    struct Row {
        tenant: Uuid,
        kind: &'static str,
        run_at: Timestamp,
        attempts: i32,
        claimed_until: Option<Timestamp>,
        completed_at: Option<Timestamp>,
        failed_at: Option<Timestamp>,
    }

    impl Row {
        fn due(tenant: Uuid, now: Timestamp) -> Row {
            Row {
                tenant,
                kind: "kernel.send",
                run_at: now - SignedDuration::from_mins(1),
                attempts: 0,
                claimed_until: None,
                completed_at: None,
                failed_at: None,
            }
        }
    }

    async fn insert(database: &Database, rows: Vec<Row>, now: Timestamp) {
        let mut insert = Query::insert();
        insert.into_table(Alias::new(TABLE)).columns(
            [
                "tenant_id",
                "id",
                "kind",
                "payload",
                "run_at",
                "attempts",
                "max_attempts",
                "claimed_until",
                "completed_at",
                "failed_at",
                "created_at",
            ]
            .map(Alias::new),
        );
        for row in rows {
            insert.values_panic([
                row.tenant.into(),
                Uuid::now_v7().into(),
                row.kind.into(),
                "{}".into(),
                row.run_at.into(),
                row.attempts.into(),
                3.into(),
                row.claimed_until.into(),
                row.completed_at.into(),
                row.failed_at.into(),
                now.into(),
            ]);
        }
        database.write().execute(&insert).await.unwrap();
    }

    fn tenant(number: u128) -> Uuid {
        // Sắp xếp được theo số: thứ tự trả về là thứ tự `tenant_id`.
        Uuid::from_u128(number)
    }

    // Chỉ khách có job thật sự tới lượt được chọn: job xong, hỏng, hẹn sau, đang có người giữ, hết lượt thử thì không;
    // bộ lọc loại job (module đang tắt) áp đúng; khách có cả job tới lượt lẫn job khác vẫn được chọn.
    #[tokio::test]
    async fn chi_chon_khach_co_job_toi_luot() {
        TestDatabase::run(async |test| {
            let database = migrated(test.url()).await;
            let now = Timestamp::now();
            let later = now + SignedDuration::from_mins(10);
            let mut rows = vec![
                Row::due(tenant(1), now),
                Row { completed_at: Some(now), ..Row::due(tenant(2), now) },
                Row { run_at: later, ..Row::due(tenant(3), now) },
                Row { claimed_until: Some(later), ..Row::due(tenant(4), now) },
                Row { failed_at: Some(now), ..Row::due(tenant(4), now) },
                Row { attempts: 3, ..Row::due(tenant(5), now) },
                Row { kind: "kernel.other", ..Row::due(tenant(6), now) },
                Row { completed_at: Some(now), ..Row::due(tenant(7), now) },
                Row { run_at: later, ..Row::due(tenant(7), now) },
                Row::due(tenant(7), now),
                // Giữ đã hết hạn: lấy lại được.
                Row {
                    claimed_until: Some(now - SignedDuration::from_mins(1)),
                    ..Row::due(tenant(8), now)
                },
            ];
            // Khách 9 có nhiều job tới hạn: vẫn chỉ một dòng.
            rows.extend((0..20).map(|_| Row::due(tenant(9), now)));
            insert(&database, rows, now).await;

            let all = due_tenants(&database, TABLE, now, None).await.unwrap();
            let ids =
                |tenants: Vec<TenantId>| tenants.iter().map(|t| t.as_uuid()).collect::<Vec<_>>();
            assert_eq!(ids(all), [tenant(1), tenant(6), tenant(7), tenant(8), tenant(9)]);

            let only = due_tenants(&database, TABLE, now, Some(&["kernel.other"])).await.unwrap();
            assert_eq!(ids(only), [tenant(6)]);
            let none = due_tenants(&database, TABLE, now, Some(&[])).await.unwrap();
            assert!(none.is_empty());
            let several =
                due_tenants(&database, TABLE, now, Some(&["kernel.send", "kernel.other"]))
                    .await
                    .unwrap();
            assert_eq!(ids(several), [tenant(1), tenant(6), tenant(7), tenant(8), tenant(9)]);
        })
        .await
        .unwrap();
    }

    // Quá `MAX_TENANTS_PER_ROUND` khách có job tới lượt: lấy đúng số đó, các khách nhỏ nhất theo `tenant_id`.
    #[tokio::test]
    async fn gioi_han_so_khach_moi_luot() {
        TestDatabase::run(async |test| {
            let database = migrated(test.url()).await;
            let now = Timestamp::now();
            let count = u128::from(MAX_TENANTS_PER_ROUND) + 10;
            insert(&database, (1..=count).map(|n| Row::due(tenant(n), now)).collect(), now).await;

            let tenants = due_tenants(&database, TABLE, now, None).await.unwrap();
            let expected: Vec<Uuid> = (1..=u128::from(MAX_TENANTS_PER_ROUND)).map(tenant).collect();
            assert_eq!(tenants.iter().map(|t| t.as_uuid()).collect::<Vec<_>>(), expected);
        })
        .await
        .unwrap();
    }
}
