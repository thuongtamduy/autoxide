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

use crate::database::Database;
use crate::error::Error;
use crate::tenancy::TenantId;

/// The next tenants that have due jobs in table `table`, at most `limit`, in the order they take their turn: the ones
/// after `last` (the tenant served last) by `tenant_id`, then round again from the smallest one up to `last` itself. Fewer
/// than `limit`: these are all of them.
//
// Vì sao một con trỏ chứ không phải "256 khách nhỏ nhất rồi xoay trong đó": khi số khách luôn có job tới hạn nhiều hơn số khách
// xét mỗi lượt thì các khách đứng sau không bao giờ tới lượt.
pub(super) async fn due_tenants(
    database: &Database,
    table: &str,
    now: Timestamp,
    kinds: Option<&[&'static str]>,
    last: Option<TenantId>,
    limit: u64,
) -> Result<Vec<TenantId>, Error> {
    // Không loại job nào được chạy: khỏi đi qua các khách.
    if kinds.is_some_and(<[_]>::is_empty) {
        return Ok(Vec::new());
    }
    let connection = database.write();
    // tenant-scope: worker chia chỗ chạy giữa MỌI khách của database; chỉ đọc `tenant_id`, việc của từng khách sau
    // đó claim trong đúng khách đó.
    let rows = connection
        .query_all_raw(statement(connection.get_database_backend(), table, now, kinds, last, limit))
        .await?;
    let mut tenants = rows
        .iter()
        .map(|row| Ok(TenantId::from_uuid(row.try_get("", "tenant_id")?)))
        .collect::<Result<Vec<_>, Error>>()?;
    // CTE đệ quy trả theo thứ tự bước nhảy, nhưng SQL không hứa thứ tự khi thiếu `ORDER BY` — mà `ORDER BY` ở câu ngoài
    // buộc database đi hết mọi khách trước khi sắp, mất `LIMIT` sớm. Sắp lại ở đây (nhiều nhất `limit` phần tử): con trỏ của
    // worker cần đúng thứ tự tới lượt.
    tenants.sort_by_key(|tenant| (last.is_some_and(|last| *tenant <= last), *tenant));
    Ok(tenants)
}

/// The skip-scan statement of [`due_tenants`].
fn statement(
    backend: DbBackend,
    table: &str,
    now: Timestamp,
    kinds: Option<&[&'static str]>,
    last: Option<TenantId>,
    limit: u64,
) -> sea_orm::Statement {
    // Tham số đánh số tường minh (`$1` Postgres, `?1` SQLite) để dùng lại `now` nhiều lần.
    let mut values: Vec<Value> = Vec::new();
    let mut mark = |value: Value| {
        values.push(value);
        match backend {
            DbBackend::Postgres => format!("${}", values.len()),
            _ => format!("?{}", values.len()),
        }
    };
    let now_mark = mark(now.into());
    let last_mark = last.map(|last| mark(last.as_uuid().into()));
    let kind_filter = match kinds {
        None => String::new(),
        // `due_tenants` đã trả rỗng cho danh sách rỗng; `IN ()` không hợp lệ nên vẫn chặn ở đây.
        Some([]) => " AND 1 = 0".to_owned(),
        Some(kinds) => {
            let marks: Vec<String> = kinds.iter().map(|kind| mark((*kind).into())).collect();
            format!(" AND \"j\".\"kind\" IN ({})", marks.join(", "))
        }
    };
    // SQLite chưa có thống kê (`ANALYZE`) thì chọn index `pending_sweep` cho bước nhảy và mỗi bước phải sắp lại (đo:
    // 2,5 giây với 1k khách); `INDEXED BY` giữ đúng index. Postgres không có cú pháp này và tự chọn đúng.
    let hint = match backend {
        DbBackend::Postgres => String::new(),
        _ => format!(" INDEXED BY \"{table}_tenant_pending_idx\""),
    };
    // Bước nhảy chỉ dùng cột có trong index (chưa xong, chưa hỏng, tới giờ), Postgres đọc thẳng index không cần bảng.
    // Điều kiện đầy đủ của "tới lượt" (`claim::pending_of`: còn lượt thử, không ai đang giữ, đúng loại) kiểm ở bước
    // dò riêng cho từng khách — một lần dò index theo `tenant_id = …`.
    let unfinished_due = format!(
        "\"j\".\"completed_at\" IS NULL AND \"j\".\"failed_at\" IS NULL AND \"j\".\"run_at\" <= {now_mark}"
    );
    // Một vòng nhảy tên `name` qua các khách thoả `from` và `to` (điều kiện trên `tenant_id`).
    let walk = |name: &str, from: &str, to: &str| {
        format!(
            "\"{name}\"(\"tenant_id\") AS (\
             SELECT (SELECT \"j\".\"tenant_id\" FROM \"{table}\" AS \"j\"{hint} WHERE {unfinished_due}{from}{to} \
             ORDER BY \"j\".\"tenant_id\" LIMIT 1) \
             UNION ALL \
             SELECT (SELECT \"j\".\"tenant_id\" FROM \"{table}\" AS \"j\"{hint} WHERE {unfinished_due}{to} \
             AND \"j\".\"tenant_id\" > \"{name}\".\"tenant_id\" ORDER BY \"j\".\"tenant_id\" LIMIT 1) \
             FROM \"{name}\" WHERE \"{name}\".\"tenant_id\" IS NOT NULL)"
        )
    };
    let ready = |name: &str| {
        format!(
            "SELECT \"{name}\".\"tenant_id\" AS \"tenant_id\" FROM \"{name}\" \
             WHERE \"{name}\".\"tenant_id\" IS NOT NULL \
             AND (SELECT 1 FROM \"{table}\" AS \"j\"{hint} WHERE \"j\".\"tenant_id\" = \"{name}\".\"tenant_id\" \
             AND {unfinished_due} AND \"j\".\"attempts\" < \"j\".\"max_attempts\" \
             AND (\"j\".\"claimed_until\" IS NULL OR \"j\".\"claimed_until\" < {now_mark}){kind_filter} LIMIT 1) \
             IS NOT NULL"
        )
    };
    // Vòng `again` (từ đầu tới con trỏ) chỉ chạy khi vòng `ahead` không đủ `limit`: `LIMIT` ở ngoài dừng `UNION ALL` sớm trên cả hai
    // database.
    let sql = match last_mark {
        None => {
            format!("WITH RECURSIVE {} {} LIMIT {limit}", walk("ahead", "", ""), ready("ahead"))
        }
        Some(last) => format!(
            "WITH RECURSIVE {}, {} {} UNION ALL {} LIMIT {limit}",
            walk("ahead", &format!(" AND \"j\".\"tenant_id\" > {last}"), ""),
            walk("again", "", &format!(" AND \"j\".\"tenant_id\" <= {last}")),
            ready("ahead"),
            ready("again")
        ),
    };
    crate::database::statement(backend, sql, values)
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::super::{MAX_TENANTS_PER_ROUND, Worker};
    use super::*;
    use crate::config::{ConfigReader, ConfigSource, DatabaseConfig};
    use crate::job::ClaimedJob;
    use crate::migration::{Migrator, ModuleMigrations};
    use crate::tenancy::DatabaseRegistry;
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

            let all = due_tenants(&database, TABLE, now, None, None, 256).await.unwrap();
            let ids =
                |tenants: Vec<TenantId>| tenants.iter().map(|t| t.as_uuid()).collect::<Vec<_>>();
            assert_eq!(ids(all), [tenant(1), tenant(6), tenant(7), tenant(8), tenant(9)]);

            let only = due_tenants(&database, TABLE, now, Some(&["kernel.other"]), None, 256)
                .await
                .unwrap();
            assert_eq!(ids(only), [tenant(6)]);
            let none = due_tenants(&database, TABLE, now, Some(&[]), None, 256).await.unwrap();
            assert!(none.is_empty());
            let both: &[&str] = &["kernel.send", "kernel.other"];
            let after = Some(TenantId::from_uuid(tenant(7)));
            let several = due_tenants(&database, TABLE, now, Some(both), None, 256).await.unwrap();
            assert_eq!(ids(several), [tenant(1), tenant(6), tenant(7), tenant(8), tenant(9)]);
            let several = due_tenants(&database, TABLE, now, Some(both), after, 256).await.unwrap();
            assert_eq!(ids(several), [tenant(8), tenant(9), tenant(1), tenant(6), tenant(7)]);
        })
        .await
        .unwrap();
    }

    // Con trỏ đi hết một vòng: các khách sau nó trước, rồi quay lại từ đầu; con trỏ là khách không còn job (hay đã xoá) vẫn đúng.
    #[tokio::test]
    async fn di_tiep_tu_khach_vua_phuc_vu() {
        TestDatabase::run(async |test| {
            let database = migrated(test.url()).await;
            let now = Timestamp::now();
            let due = [10, 20, 30, 40, 50];
            insert(&database, due.map(|n| Row::due(tenant(n), now)).into(), now).await;
            let next = async |last: Option<u128>, limit: u64| {
                let last = last.map(|n| TenantId::from_uuid(tenant(n)));
                let found = due_tenants(&database, TABLE, now, None, last, limit).await.unwrap();
                found.iter().map(|t| t.as_uuid().as_u128()).collect::<Vec<_>>()
            };
            assert_eq!(next(None, 2).await, [10, 20]);
            assert_eq!(next(Some(20), 2).await, [30, 40]);
            assert_eq!(next(Some(40), 2).await, [50, 10]);
            assert_eq!(next(Some(50), 2).await, [10, 20]);
            assert_eq!(next(Some(25), 9).await, [30, 40, 50, 10, 20]);
            assert_eq!(next(Some(30), 9).await, [40, 50, 10, 20, 30]);
            assert_eq!(next(Some(99), 1).await, [10]);
            assert_eq!(next(Some(0), 1).await, [10]);
        })
        .await
        .unwrap();
    }

    /// `workers` workers on `database`, running no job.
    fn workers(database: &Database, workers: usize) -> Vec<Worker> {
        let registry = DatabaseRegistry::single(database.clone());
        let worker = || Worker::new(registry.clone(), vec!["kernel"], HashMap::new(), vec![], 4);
        std::iter::repeat_with(worker).take(workers).collect()
    }

    /// Nhiều khách hơn [`MAX_TENANTS_PER_ROUND`], khách nào cũng luôn còn job tới hạn: `count` khách, mỗi khách ba job.
    async fn crowd(database: &Database, count: u128, now: Timestamp) {
        for _ in 0..3 {
            insert(database, (1..=count).map(|n| Row::due(tenant(n), now)).collect(), now).await;
        }
    }

    // Không khách nào bị bỏ đói: một vòng đủ cho mọi khách thì ai cũng được phục vụ đúng một lần, vòng sau lại đúng một lần nữa.
    #[tokio::test]
    async fn moi_khach_deu_toi_luot() {
        TestDatabase::run(async |test| {
            let database = migrated(test.url()).await;
            let count = 300;
            assert!(count > u128::from(MAX_TENANTS_PER_ROUND));
            crowd(&database, count, Timestamp::now()).await;
            let worker = workers(&database, 1).remove(0);
            let mut served: HashMap<Uuid, usize> = HashMap::new();
            for turn in 1..=2 {
                for _ in 0..count / 4 {
                    let (_, jobs) = worker.claim(&database, "kernel", 4).await.unwrap();
                    assert_eq!(jobs.len(), 4);
                    for job in jobs {
                        *served.entry(job.tenant.as_uuid()).or_default() += 1;
                    }
                }
                let wrong: Vec<_> = (1..=count)
                    .map(|n| (n, served.get(&tenant(n)).copied().unwrap_or(0)))
                    .filter(|(_, times)| *times != turn)
                    .collect();
                assert!(wrong.is_empty(), "turn {turn}: {} tenants: {wrong:?}", wrong.len());
            }
        })
        .await
        .unwrap();
    }

    // Hai worker cùng nhận việc, mỗi bên một con trỏ: không job nào nhận hai lần, không khách nào bị bỏ sót.
    #[tokio::test]
    async fn hai_worker_cung_luc_khong_bo_sot_khach_nao() {
        TestDatabase::run(async |test| {
            let database = migrated(test.url()).await;
            let count = 300;
            crowd(&database, count, Timestamp::now()).await;
            let rounds = workers(&database, 2).into_iter().map(|worker| {
                let database = database.clone();
                tokio::spawn(async move {
                    let mut claimed = Vec::new();
                    for _ in 0..count / 4 {
                        claimed.extend(worker.claim(&database, "kernel", 4).await.unwrap().1);
                    }
                    claimed
                })
            });
            let rounds = futures_util::future::join_all(rounds).await;
            let claimed: Vec<ClaimedJob> = rounds.into_iter().flat_map(Result::unwrap).collect();
            let jobs: HashSet<Uuid> = claimed.iter().map(|job| job.id).collect();
            assert_eq!(jobs.len(), claimed.len());
            let served: HashSet<Uuid> = claimed.iter().map(|job| job.tenant.as_uuid()).collect();
            assert_eq!(served.len() as u128, count);
        })
        .await
        .unwrap();
    }
}
