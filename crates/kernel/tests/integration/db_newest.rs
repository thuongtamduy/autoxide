//! `Find::newest_per`: dòng mới nhất của từng khoá trong một câu (`UNION ALL`), đúng dòng, khoá không có dòng, bộ lọc
//! khác áp lên mọi nhánh, và cách ly khách (khách A không thấy dòng của khách B dù đúng khoá) — chạy giống nhau trên
//! SQLite và Postgres. Câu đi theo index `(tenant_id, key, created)` được kiểm ở test kế hoạch của `webhooks`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_attempt", scope = tenant)]
struct Attempt {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    owner_id: Uuid,
    created: i64,
    status: String,
}

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_attempt"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    tx.sql(
        "CREATE TABLE kernel_t_attempt (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, owner_id uuid NOT NULL, \
         created bigint NOT NULL, status varchar(20) NOT NULL)",
    )
    .execute()
    .await
    .unwrap();
    tx.sql("CREATE INDEX kernel_t_attempt_owner_idx ON kernel_t_attempt (tenant_id, owner_id, created)")
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
    database
}

fn tenant(database: &Database, n: u128) -> TenantContext {
    TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(n)),
        format!("t{n}"),
        format!("Tenant {n}"),
        TenantStatus::Active,
        MAIN_PLACEMENT,
        database.clone(),
    )
}

fn owner(n: u128) -> Uuid {
    Uuid::from_u128(0x100 + n)
}

/// `(chủ, created, status)` → một dòng mỗi bộ, của khách `who`.
async fn insert(who: &TenantContext, rows: &[(u128, i64, &str)]) {
    let tx = who.db().begin_write().await.unwrap();
    for (n, created, status) in rows {
        let row = Attempt {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(who.id()),
            owner_id: owner(*n),
            created: *created,
            status: (*status).to_owned(),
        };
        tx.insert(row).exec().await.unwrap();
    }
    tx.commit().await.unwrap();
}

async fn newest(who: &TenantContext, owners: &[u128]) -> Vec<(u128, i64)> {
    let keys = owners.iter().map(|n| owner(*n)).collect::<Vec<_>>();
    let rows = who
        .db()
        .read()
        .find::<Attempt>()
        .newest_per(Attempt::OWNER_ID, keys, Attempt::CREATED)
        .await
        .unwrap();
    let mut found: Vec<(u128, i64)> =
        rows.iter().map(|row| (row.owner_id.as_u128() - 0x100, row.created)).collect();
    found.sort_unstable();
    found
}

#[tokio::test]
async fn dong_moi_nhat_moi_khoa_va_khoa_khong_co_dong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        insert(&a, &[(1, 10, "old"), (1, 30, "new"), (1, 20, "mid"), (2, 5, "only")]).await;

        // Khoá 3 không có dòng nào: vắng mặt, không lỗi; khoá 1 lấy đúng dòng có `created` lớn nhất.
        assert_eq!(newest(&a, &[1, 2, 3]).await, vec![(1, 30), (2, 5)]);
        assert_eq!(newest(&a, &[]).await, Vec::<(u128, i64)>::new());
        assert_eq!(newest(&a, &[3]).await, Vec::<(u128, i64)>::new());
        // Cùng một khoá hai lần: hai nhánh, hai bản của cùng một dòng — người gọi gom theo khoá.
        assert_eq!(newest(&a, &[2, 2]).await, vec![(2, 5), (2, 5)]);

        let rows = a
            .db()
            .read()
            .find::<Attempt>()
            .newest_per(Attempt::OWNER_ID, [owner(1)], Attempt::CREATED)
            .await
            .unwrap();
        assert_eq!(rows[0].status, "new");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_loc_khac_ap_len_moi_nhanh() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        insert(&a, &[(1, 10, "ok"), (1, 20, "ok"), (1, 30, "failed"), (2, 7, "failed")]).await;
        let rows = a
            .db()
            .read()
            .find::<Attempt>()
            .filter(Attempt::STATUS.eq("ok".to_owned()))
            .newest_per(Attempt::OWNER_ID, [owner(1), owner(2)], Attempt::CREATED)
            .await
            .unwrap();
        // Dòng "failed" bị loại trước khi chọn mới nhất: khoá 1 còn dòng 20, khoá 2 không còn dòng.
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].owner_id, rows[0].created), (owner(1), 20));

        // Câu đã có ORDER BY / LIMIT: từ chối, không chạy.
        let shaped = a
            .db()
            .read()
            .find::<Attempt>()
            .limit(1)
            .newest_per(Attempt::OWNER_ID, [owner(1)], Attempt::CREATED)
            .await;
        assert!(shaped.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_a_khong_thay_dong_cua_khach_b() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let b = tenant(&database, 0xB);
        // Cùng khoá `owner(1)` ở cả hai khách; B có dòng mới hơn và một khoá A không có.
        insert(&a, &[(1, 10, "a")]).await;
        insert(&b, &[(1, 99, "b"), (2, 50, "b")]).await;

        assert_eq!(newest(&a, &[1, 2]).await, vec![(1, 10)]);
        assert_eq!(newest(&b, &[1, 2]).await, vec![(1, 99), (2, 50)]);
        let theirs = a
            .db()
            .read()
            .find::<Attempt>()
            .newest_per(Attempt::OWNER_ID, [owner(1), owner(2)], Attempt::CREATED)
            .await
            .unwrap();
        assert!(theirs.iter().all(|row| row.tenant_id == TenantKey::new(a.id())), "{theirs:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_tran_khoa_chay_nhieu_cau_ca_hai_database() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        // 1 000 khoá = ba câu (400 + 400 + 200): quá 500 vế của một câu ghép trên SQLite nếu gộp một câu.
        let mut rows = Vec::new();
        for n in 0..1000u128 {
            rows.push((n, 1, "old"));
            rows.push((n, 2, "new"));
        }
        insert(&a, &rows).await;
        let owners: Vec<u128> = (0..1000).collect();
        let found = newest(&a, &owners).await;
        assert_eq!(found.len(), 1000);
        assert!(found.iter().all(|(_, created)| *created == 2), "mỗi khoá một dòng mới nhất");
        assert_eq!(found.first(), Some(&(0, 2)));
        assert_eq!(found.last(), Some(&(999, 2)));

        // Vượt trần: lỗi rõ, không chạy câu nào.
        let owners: Vec<u128> = (0..1001).collect();
        let keys: Vec<Uuid> = owners.iter().map(|n| owner(*n)).collect();
        let error = a
            .db()
            .read()
            .find::<Attempt>()
            .newest_per(Attempt::OWNER_ID, keys, Attempt::CREATED)
            .await
            .unwrap_err();
        assert!(format!("{error:?}").contains("at most 1000"), "{error:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_loc_gan_qua_nhieu_gia_tri_bi_tu_choi_ro_rang() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        insert(&a, &[(1, 1, "x")]).await;
        // 31 bộ lọc, mỗi bộ 1 000 giá trị gắn từng cái (danh sách dài hơn mới gửi thành một tham số): mỗi nhánh lặp
        // lại 31 000 giá trị, một câu không chứa nổi cả một khoá.
        let read = a.db().read();
        let mut find = read.find::<Attempt>();
        for group in 0..31 {
            let statuses: Vec<String> = (0..1000).map(|n| format!("s{group}-{n}")).collect();
            find = find.filter(Attempt::STATUS.is_in(statuses));
        }
        let error =
            find.newest_per(Attempt::OWNER_ID, [owner(1)], Attempt::CREATED).await.unwrap_err();
        assert!(format!("{error:?}").contains("bind"), "{error:?}");
        // Bộ lọc vừa phải: chia câu theo số giá trị, kết quả vẫn đúng.
        let statuses: Vec<String> =
            (0..200).map(|n| format!("s{n}")).chain(["x".to_owned()]).collect();
        let rows = a
            .db()
            .read()
            .find::<Attempt>()
            .filter(Attempt::STATUS.is_in(statuses))
            .newest_per(Attempt::OWNER_ID, (0..300u128).map(owner), Attempt::CREATED)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trung_thoi_diem_lay_id_lon_hon() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        // Cùng `created`; `Uuid::now_v7` tăng dần nên dòng ghi sau có id lớn hơn.
        insert(&a, &[(1, 10, "first")]).await;
        insert(&a, &[(1, 10, "second")]).await;
        for _ in 0..3 {
            let rows = a
                .db()
                .read()
                .find::<Attempt>()
                .newest_per(Attempt::OWNER_ID, [owner(1)], Attempt::CREATED)
                .await
                .unwrap();
            assert_eq!(rows[0].status, "second");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn handle_moi_khach_lay_dong_moi_nhat_qua_moi_khach() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let b = tenant(&database, 0xB);
        insert(&a, &[(1, 10, "a")]).await;
        insert(&b, &[(1, 99, "b")]).await;
        let rows = all_tenants(&database)
            .read()
            .find::<Attempt>()
            .newest_per(Attempt::OWNER_ID, [owner(1)], Attempt::CREATED)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].created, rows[0].status.as_str()), (99, "b"));
    })
    .await
    .unwrap();
}
