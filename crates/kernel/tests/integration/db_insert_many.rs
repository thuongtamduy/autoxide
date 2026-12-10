//! `insert_many` chia danh sách dài thành nhiều câu: vượt trần tham số một câu của
//! SQLite (32 766) vẫn chạy, giống Postgres; các lô nguyên tử (savepoint); upsert nhiều lô; cách ly khách ở lô sau.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Expr, Queries as _, Record, TenantKey, is_unique_violation};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::{all_tenants, register_tenant_tables};
use uuid::Uuid;

// Bốn cột: một câu mang tối đa 2 500 dòng (10 000 giá trị), nên 10 000 dòng là bốn câu, 40 000 giá trị.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_t_bulk", scope = tenant)]
struct Bulk {
    id: Uuid,
    tenant_id: TenantKey,
    code: String,
    amount: i64,
}

const ROWS: u128 = 10_000;

async fn open(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs(vec![("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    register_tenant_tables(&["kernel_t_bulk"]);
    let tx = all_tenants(&database).begin_write().await.unwrap();
    // Khoá unique KHÔNG có tenant_id: va chạm giữa hai khách thành lỗi unique.
    tx.sql("CREATE TABLE kernel_t_bulk (id uuid PRIMARY KEY, tenant_id uuid NOT NULL, code varchar(40) NOT NULL, amount bigint NOT NULL)")
        .execute()
        .await
        .unwrap();
    tx.sql("CREATE UNIQUE INDEX kernel_t_bulk_code ON kernel_t_bulk (code)")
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

// Dòng thứ `n` của khách `ctx`: mã `<tiền tố>-<n>`, id khác nhau giữa hai khách.
fn rows(ctx: &TenantContext, prefix: &str, amount: i64) -> Vec<Bulk> {
    let key = TenantKey::new(ctx.id());
    let base = ctx.id().as_uuid().as_u128() << 32;
    (0..ROWS)
        .map(|n| Bulk {
            id: Uuid::from_u128(base + n),
            tenant_id: key,
            code: format!("{prefix}-{n}"),
            amount,
        })
        .collect()
}

async fn count(ctx: &TenantContext) -> i64 {
    ctx.db().read().find::<Bulk>().count().await.unwrap()
}

#[tokio::test]
async fn chen_nhieu_dong_vuot_tran_mot_cau_thanh_cong_va_doc_lai_du() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let tx = a.db().begin_write().await.unwrap();
        assert_eq!(tx.insert_many(rows(&a, "a", 1)).exec().await.unwrap(), 10_000);
        tx.commit().await.unwrap();
        let back = a.db().read().find::<Bulk>().all().await.unwrap();
        assert_eq!(back.len(), 10_000);
        let mut codes: Vec<String> = back.into_iter().map(|row| row.code).collect();
        codes.sort();
        let mut expected: Vec<String> = (0..ROWS).map(|n| format!("a-{n}")).collect();
        expected.sort();
        assert_eq!(codes, expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_unique_o_lo_sau_go_ca_lo_truoc_va_transaction_dung_tiep_duoc() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let key = TenantKey::new(a.id());
        let tx = a.db().begin_write().await.unwrap();
        let taken =
            Bulk { id: Uuid::from_u128(1), tenant_id: key, code: "a-9999".into(), amount: 0 };
        tx.insert(taken).exec().await.unwrap();
        tx.commit().await.unwrap();

        // Dòng cuối (lô thứ tư) va mã đã có: ba lô đầu đã chạy cũng phải được gỡ.
        let tx = a.db().begin_write().await.unwrap();
        let error = tx.insert_many(rows(&a, "a", 1)).exec().await.unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        assert_eq!(tx.find::<Bulk>().count().await.unwrap(), 1);
        // Transaction vẫn dùng được (Postgres: savepoint đã gỡ trạng thái lỗi), như sau một câu lỗi.
        let more = Bulk { id: Uuid::from_u128(2), tenant_id: key, code: "more".into(), amount: 0 };
        tx.insert(more).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(count(&a).await, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn upsert_nhieu_lo_cap_nhat_va_bo_qua_dung_so_dong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let tx = a.db().begin_write().await.unwrap();
        tx.insert_many(rows(&a, "a", 1)).exec().await.unwrap();
        // Cùng mã, id mới: `DO NOTHING` bỏ qua cả 10 000 dòng.
        let fresh: Vec<Bulk> = rows(&a, "a", 2)
            .into_iter()
            .map(|row| Bulk { id: Uuid::from_u128(row.id.as_u128() + ROWS), ..row })
            .collect();
        let skipped =
            tx.insert_many(fresh.clone()).on_conflict_do_nothing([Bulk::CODE.key()]).exec().await;
        assert_eq!(skipped.unwrap(), 0);
        // `DO UPDATE` đổi đủ 10 000 dòng (có điều kiện khách, kiểm theo từng lô).
        let updated = tx
            .insert_many(fresh)
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .exec()
            .await;
        assert_eq!(updated.unwrap(), 10_000);
        // `DO UPDATE SET cột = biểu thức` nhiều lô: cộng dồn trên dòng có sẵn, 2 + 10 = 12.
        let added = tx
            .insert_many(rows(&a, "a", 10))
            .on_conflict_set(
                [Bulk::CODE.key()],
                [Bulk::AMOUNT.set_to(Bulk::AMOUNT.expr() + Expr::value(10))],
            )
            .exec()
            .await;
        assert_eq!(added.unwrap(), 10_000);
        tx.commit().await.unwrap();
        let read = a.db().read();
        assert_eq!(read.find::<Bulk>().filter(Bulk::AMOUNT.eq(12)).count().await.unwrap(), 10_000);
        assert_eq!(count(&a).await, 10_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dong_cua_khach_khac_o_lo_sau_van_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));

        // Một dòng mang tenant_id của A nằm ở lô cuối của danh sách của B: từ chối trước khi gửi câu nào.
        let mut list = rows(&b, "b", 1);
        if let Some(last) = list.last_mut() {
            last.tenant_id = TenantKey::new(a.id());
        }
        let tx = b.db().begin_write().await.unwrap();
        let error = tx.insert_many(list).exec().await.unwrap_err();
        assert!(error.to_string().contains("another tenant"), "{error:?}");
        assert_eq!(tx.find::<Bulk>().count().await.unwrap(), 0);
        tx.rollback().await.unwrap();

        // Upsert của B va mã của A ở lô cuối: lỗi unique (không ghi đè dòng của A), lô trước của B được gỡ.
        let tx = a.db().begin_write().await.unwrap();
        let key = TenantKey::new(a.id());
        let of_a =
            Bulk { id: Uuid::from_u128(1), tenant_id: key, code: "b-9999".into(), amount: 7 };
        tx.insert(of_a).exec().await.unwrap();
        tx.commit().await.unwrap();
        let tx = b.db().begin_write().await.unwrap();
        let error = tx
            .insert_many(rows(&b, "b", 1))
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .exec()
            .await
            .unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        assert_eq!(tx.find::<Bulk>().count().await.unwrap(), 0);
        tx.commit().await.unwrap();
        assert_eq!(count(&b).await, 0);
        let read = a.db().read();
        assert_eq!(read.find::<Bulk>().filter(Bulk::AMOUNT.eq(7)).count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn upsert_mot_lo_va_dong_khach_khac_khong_ghi_dong_nao_cua_lo() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let (a, b) = (tenant(&database, 0xA), tenant(&database, 0xB));
        let tx = a.db().begin_write().await.unwrap();
        let of_a = Bulk {
            id: Uuid::from_u128(1),
            tenant_id: TenantKey::new(a.id()),
            code: "x".into(),
            amount: 7,
        };
        tx.insert(of_a).exec().await.unwrap();
        tx.commit().await.unwrap();

        // Một câu: hai dòng mới của B ghi được, dòng thứ ba va mã của A. Cả câu bị gỡ, transaction dùng tiếp được.
        let key = TenantKey::new(b.id());
        let list: Vec<Bulk> = ["new-1", "new-2", "x"]
            .iter()
            .zip(10_u128..)
            .map(|(code, n)| Bulk {
                id: Uuid::from_u128(n),
                tenant_id: key,
                code: (*code).into(),
                amount: 1,
            })
            .collect();
        let tx = b.db().begin_write().await.unwrap();
        let error = tx
            .insert_many(list)
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .exec()
            .await
            .unwrap_err();
        assert!(is_unique_violation(&error), "{error:?}");
        assert_eq!(tx.find::<Bulk>().count().await.unwrap(), 0);
        let more = Bulk { id: Uuid::from_u128(20), tenant_id: key, code: "more".into(), amount: 1 };
        tx.insert(more).exec().await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(count(&b).await, 1);
        let read = a.db().read();
        assert_eq!(read.find::<Bulk>().filter(Bulk::AMOUNT.eq(7)).count().await.unwrap(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bien_mot_cau_day_cong_mot_dong() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        // Bốn cột: một câu mang 2 500 dòng; 2 501 dòng là hai câu (2 500 + 1).
        let list: Vec<Bulk> = rows(&a, "a", 1).into_iter().take(2_501).collect();
        let tx = a.db().begin_write().await.unwrap();
        assert_eq!(tx.insert_many(list.clone()).exec().await.unwrap(), 2_501);
        let again = tx.insert_many(list).on_conflict_do_nothing([Bulk::CODE.key()]).exec().await;
        assert_eq!(again.unwrap(), 0);
        tx.commit().await.unwrap();
        assert_eq!(count(&a).await, 2_501);
    })
    .await
    .unwrap();
}

/// Upsert `DO UPDATE` có hai dòng cùng khoá đích trong một lệnh: cùng một lỗi rõ trên cả hai database, không gửi gì
/// (Postgres từng báo lỗi riêng của nó, SQLite thì cập nhật hai lần) — kể cả khi hai dòng nằm ở hai lô khác nhau.
/// `DO NOTHING` vẫn nhận (dòng sau bị bỏ qua như va chạm thường).
#[tokio::test]
async fn upsert_hai_dong_cung_khoa_trong_mot_lenh_bi_tu_choi_nhu_nhau() {
    TestDatabase::run(async |test| {
        let database = open(test).await;
        let a = tenant(&database, 0xA);
        let key = TenantKey::new(a.id());
        let row = |n: u128, code: &str, amount: i64| Bulk {
            id: Uuid::from_u128(0xA0 + n),
            tenant_id: key,
            code: code.to_owned(),
            amount,
        };
        let tx = a.db().begin_write().await.unwrap();
        let twice = vec![row(1, "x", 1), row(2, "y", 1), row(3, "x", 5)];
        let error = tx
            .insert_many(twice.clone())
            .on_conflict_set(
                [Bulk::CODE.key()],
                [Bulk::AMOUNT.set_to(Bulk::AMOUNT.expr() + Expr::value(1))],
            )
            .exec()
            .await
            .unwrap_err();
        assert!(error.to_string().contains("same (code)"), "{error}");
        let error = tx
            .insert_many(twice.clone())
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .exec()
            .await
            .unwrap_err();
        assert!(error.to_string().contains("same (code)"), "{error}");
        // Hai lô: 2 500 dòng mỗi câu, dòng trùng ở câu thứ hai.
        let mut long: Vec<Bulk> = rows(&a, "l", 1).into_iter().take(3_000).collect();
        long.push(Bulk { id: Uuid::from_u128(0xFFFF_0000), ..long[0].clone() });
        let split = tx
            .insert_many(long)
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .exec()
            .await;
        assert!(split.unwrap_err().to_string().contains("same (code)"));
        // Mệnh đề sau thay mệnh đề trước: `DO UPDATE` rồi `DO NOTHING` là `DO NOTHING` (khoá trùng được nhận).
        let replaced = tx
            .insert_many(vec![row(7, "z", 1), row(8, "z", 2)])
            .on_conflict_update([Bulk::CODE.key()], [Bulk::AMOUNT.updated()])
            .on_conflict_do_nothing([Bulk::CODE.key()])
            .exec()
            .await;
        assert_eq!(replaced.unwrap(), 1);
        assert_eq!(
            tx.insert_many(twice).on_conflict_do_nothing([Bulk::CODE.key()]).exec().await.unwrap(),
            2
        );
        tx.commit().await.unwrap();
        assert_eq!(count(&a).await, 3, "nothing of the refused upserts was written");
    })
    .await
    .unwrap();
}
