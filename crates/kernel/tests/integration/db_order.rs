//! Chỗ đứng của `NULL` khi sắp: một quy ước cho SQLite và Postgres (`NULL` là giá trị lớn nhất), hai hàm nêu rõ chiều
//! ngược lại, và index thường vẫn dùng được. Hai database mặc định ngược nhau, nên không ghi `NULLS …` thì cùng một
//! câu trả hai kết quả.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Cond, Queries as _, Record, TenantKey, count};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_visit", scope = tenant)]
struct Visit {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    place: String,
    seen: Option<i64>,
}

const TABLE: &str = "CREATE TABLE kernel_t_visit (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, \
                     place varchar(20) NOT NULL, seen bigint)";
const INDEX: &str = "CREATE INDEX kernel_t_visit_seen_idx ON kernel_t_visit (tenant_id, seen)";

async fn open(test: &TestDatabase) -> Database {
    let database = test.connect().await.unwrap();
    register_tenant_tables(&["kernel_t_visit"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    tx.sql(TABLE).execute().await.unwrap();
    tx.sql(INDEX).execute().await.unwrap();
    tx.commit().await.unwrap();
    database
}

fn tenant(database: &Database) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(1)),
        "t1",
        "Tenant 1",
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

async fn insert(owner: &TenantContext, rows: &[(&str, Option<i64>)]) {
    let tx = owner.db().begin_write().await.unwrap();
    for (place, seen) in rows {
        let row = Visit {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(owner.id()),
            place: (*place).to_owned(),
            seen: *seen,
        };
        tx.insert(row).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
}

fn seen(rows: Vec<Visit>) -> Vec<Option<i64>> {
    rows.into_iter().map(|row| row.seen).collect()
}

#[tokio::test]
async fn null_dung_cung_mot_cho_tren_ca_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let owner = tenant(&database);
        insert(&owner, &[("a", Some(2)), ("b", None), ("c", Some(1))]).await;
        let read = owner.db().read();

        let up = read.find::<Visit>().order_asc(Visit::SEEN).all().await.unwrap();
        assert_eq!(seen(up), [Some(1), Some(2), None], "tăng dần: NULL cuối");
        let down = read.find::<Visit>().order_desc(Visit::SEEN).all().await.unwrap();
        assert_eq!(seen(down), [None, Some(2), Some(1)], "giảm dần: đúng chiều ngược lại");

        // LIMIT cắt theo đúng thứ tự đó: đây là chỗ một dòng NULL từng bị bỏ đói.
        let one = read.find::<Visit>().order_asc(Visit::SEEN).limit(1).all().await.unwrap();
        assert_eq!(seen(one), [Some(1)]);

        // Khoá dòng (`FOR UPDATE`) và `with` cùng quy ước.
        let tx = owner.db().begin_write().await.unwrap();
        let locked = tx.find::<Visit>().for_update().order_asc(Visit::SEEN).all().await.unwrap();
        assert_eq!(seen(locked), [Some(1), Some(2), None]);
        tx.commit().await.unwrap();
        let with = read.find::<Visit>().with((Visit::PLACE,)).order_asc(Visit::SEEN);
        let with: Vec<String> =
            with.all().await.unwrap().into_iter().map(|(_, (place,))| place).collect();
        assert_eq!(with, ["c", "a", "b"]);

        // Nhóm: theo cột nhóm.
        let groups = read.find::<Visit>().select((Visit::SEEN, count())).group_by(Visit::SEEN);
        let groups = groups.order_desc(Visit::SEEN).all().await.unwrap();
        assert_eq!(groups, [(None, 1), (Some(2), 1), (Some(1), 1)]);

        // Điều kiện OR không loại được NULL: thứ tự vẫn ghi rõ chỗ của NULL.
        let either = Cond::any().with(Visit::SEEN.gt(Some(0))).with(Visit::PLACE.eq("b".into()));
        let rows = read.find::<Visit>().filter(either).order_asc(Visit::SEEN).all().await;
        assert_eq!(seen(rows.unwrap()), [Some(1), Some(2), None]);
        let negated = !Visit::SEEN.is_not_null();
        let rows = read
            .find::<Visit>()
            .filter(Cond::any().with(negated).with(Visit::SEEN.eq(Some(1))))
            .order_asc(Visit::SEEN)
            .all()
            .await;
        assert_eq!(seen(rows.unwrap()), [Some(1), None]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn neu_ro_null_dau_hay_cuoi() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let owner = tenant(&database);
        insert(&owner, &[("a", Some(2)), ("b", None), ("c", Some(1))]).await;
        let read = owner.db().read();
        let first = read.find::<Visit>().order_asc_nulls_first(Visit::SEEN).all().await.unwrap();
        assert_eq!(seen(first), [None, Some(1), Some(2)]);
        let last = read.find::<Visit>().order_desc_nulls_last(Visit::SEEN).all().await.unwrap();
        assert_eq!(seen(last), [Some(2), Some(1), None]);
    })
    .await
    .unwrap();
}

/// Dòng mới nhất của một khoá: `NULL` cũng là giá trị lớn nhất, như `order_desc`.
#[tokio::test]
async fn dong_moi_nhat_cung_quy_uoc() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let owner = tenant(&database);
        insert(&owner, &[("a", Some(2)), ("a", None), ("a", Some(1))]).await;
        let read = owner.db().read();
        let keys = || ["a".to_owned()];
        let newest = read.find::<Visit>().newest_per(Visit::PLACE, keys(), Visit::SEEN).await;
        assert_eq!(seen(newest.unwrap()), [None]);
        let known = read.find::<Visit>().filter(Visit::SEEN.is_not_null());
        let newest = known.newest_per(Visit::PLACE, keys(), Visit::SEEN).await;
        assert_eq!(seen(newest.unwrap()), [Some(2)]);
    })
    .await
    .unwrap();
}

/// Quy ước là thứ tự gốc của index: đi theo index, không có bước sắp, trên cả hai database.
#[tokio::test]
async fn sap_theo_cot_co_null_van_di_theo_index() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let owner = tenant(&database);
        let rows: Vec<(&str, Option<i64>)> =
            (0..2_000_i64).map(|n| ("p", (n % 5 != 0).then_some(n))).collect();
        insert(&owner, &rows).await;
        let handle = all_tenants(&database);
        if test.backend() == DatabaseBackend::Postgres {
            let tx = handle.begin_write().await.unwrap();
            tx.sql("ANALYZE kernel_t_visit").execute().await.unwrap();
            tx.commit().await.unwrap();
        }
        let read = owner.db().read();
        let (_, statements) = test
            .statements(async {
                read.find::<Visit>().order_asc(Visit::SEEN).limit(20).all().await.unwrap();
                read.find::<Visit>().order_desc(Visit::SEEN).limit(20).all().await.unwrap();
                // Đã lọc NULL: không ghi `NULLS …`, nên SQLite nhóm và sắp cùng một lượt đọc index.
                read.find::<Visit>()
                    .filter(Visit::SEEN.is_not_null())
                    .select((Visit::SEEN,))
                    .group_by(Visit::SEEN)
                    .order_asc(Visit::SEEN)
                    .limit(20)
                    .all()
                    .await
                    .unwrap();
            })
            .await;
        let statements: Vec<&String> =
            statements.iter().filter(|sql| sql.contains("kernel_t_visit")).collect();
        assert_eq!(statements.len(), 3, "{statements:#?}");
        for sql in statements {
            let plan = plan(&handle, test.backend(), sql).await;
            let message = format!("{sql}\n{plan:#?}");
            assert!(plan.iter().any(|line| line.contains("kernel_t_visit_seen_idx")), "{message}");
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE") && !line.contains("Sort")),
                "{message}"
            );
        }
    })
    .await
    .unwrap();
}

/// Kế hoạch của câu kernel đã gửi. Tham số chỉ có hai: khách, rồi `LIMIT`.
async fn plan(
    database: &autoxide_kernel::db::AllTenants<'_>,
    backend: DatabaseBackend,
    sql: &str,
) -> Vec<String> {
    let read = database.read();
    if backend == DatabaseBackend::Sqlite {
        let rows = read.sql(&format!("EXPLAIN QUERY PLAN {sql}"));
        let rows = rows.all::<(i64, i64, i64, String)>().await.unwrap();
        return rows.into_iter().map(|(_, _, _, detail)| detail).collect();
    }
    let tenant = format!("'{}'::uuid", Uuid::from_u128(1));
    let sql = sql.replace("$2", "20").replace("$1", &tenant);
    let rows = read.sql(&format!("EXPLAIN {sql}")).all::<(String,)>().await.unwrap();
    rows.into_iter().map(|(line,)| line).collect()
}
