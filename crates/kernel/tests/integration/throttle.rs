//! `Throttle` đếm trong database: chặn khi vượt giới hạn, hết cửa sổ thì đếm lại, đếm đồng thời
//! không mất lần nào, bắn đồng thời không vượt giới hạn, mỗi khách đếm riêng. Chạy trên cả SQLite
//! và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use jiff::SignedDuration;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::throttle::{Outcome, Throttle};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_throttle",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "demo",
                        &[autoxide_kernel::migration::HelperTable::Throttle],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "demo",
                        &[autoxide_kernel::migration::HelperTable::Throttle],
                    );
                },
            )]
        })
    }
}

async fn database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    Modules::new(vec![Box::new(Demo)]).unwrap().migrator().unwrap().up(&database).await.unwrap();
    database
}

async fn sql(database: &Database, text: &str) -> i64 {
    let backend = database.read().get_database_backend();
    let row = database
        .read()
        .query_one_raw(autoxide_kernel::database::statement(backend, text, []))
        .await
        .unwrap();
    row.map_or(0, |row| row.try_get_by_index::<i64>(0).unwrap())
}

#[tokio::test]
async fn vuot_gioi_han_thi_chan_roi_xoa_thi_quen() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Throttle::new("demo", 3, Duration::from_secs(900)).unwrap();
        for _ in 0..3 {
            assert_eq!(throttle.hit(&tenant, "ip:a").await.unwrap(), Outcome::Allowed);
        }
        let Outcome::Limited { retry_after } = throttle.hit(&tenant, "ip:a").await.unwrap() else {
            panic!()
        };
        assert!((899..=900).contains(&retry_after), "{retry_after}");
        // Đang bị chặn: lần sau không đếm thêm, vẫn bị chặn.
        assert!(!throttle.hit(&tenant, "ip:a").await.unwrap().is_allowed());
        assert!(
            throttle.check(&tenant, "ip:b").await.unwrap().is_allowed(),
            "other keys are not affected"
        );
        // Khoá không lưu nguyên văn.
        assert_eq!(
            sql(&database, "SELECT COUNT(*) FROM demo_throttle WHERE key = 'ip:a'").await,
            0
        );
        throttle.clear(&tenant, "ip:a").await.unwrap();
        assert!(throttle.check(&tenant, "ip:a").await.unwrap().is_allowed());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_cua_so_thi_dem_lai_va_don_dep() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Throttle::new("demo", 2, Duration::from_secs(60))
            .unwrap()
            .with_lock(Duration::from_secs(600))
            .unwrap();
        for _ in 0..3 {
            let _ = throttle.hit(&tenant, "k").await.unwrap();
        }
        let Outcome::Limited { retry_after } = throttle.check(&tenant, "k").await.unwrap() else { panic!() };
        assert!(retry_after > 60, "lock is longer than the window: {retry_after}");
        // Thời gian trôi qua: hết chặn và hết cửa sổ.
        let backend = database.write().get_database_backend();
        let past = "UPDATE demo_throttle SET locked_until = '2000-01-01 00:00:00+00:00', window_started_at = '2000-01-01 00:00:00+00:00'";
        database.write().execute_raw(autoxide_kernel::database::statement(backend, past, [])).await.unwrap();
        assert!(throttle.hit(&tenant, "k").await.unwrap().is_allowed());
        assert_eq!(sql(&database, "SELECT CAST(count AS BIGINT) FROM demo_throttle").await, 1);
        throttle.refund(&tenant, "k").await.unwrap();
        assert_eq!(sql(&database, "SELECT CAST(count AS BIGINT) FROM demo_throttle").await, 0);
        // Dọn: dòng của cửa sổ cũ, không còn chặn.
        throttle.record(&tenant, "old").await.unwrap();
        let old = "UPDATE demo_throttle SET window_started_at = '2000-01-01 00:00:00+00:00'";
        database.write().execute_raw(autoxide_kernel::database::statement(backend, old, [])).await.unwrap();
        throttle.record(&tenant, "fresh").await.unwrap();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let removed = throttle.purge(&write, Timestamp::now() - SignedDuration::from_hours(24)).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(removed, 2);
        assert_eq!(sql(&database, "SELECT COUNT(*) FROM demo_throttle").await, 1);
    })
    .await
    .unwrap();
}

/// Đếm đồng thời (kể cả lần đầu, khi chưa có dòng nào): không mất lần nào.
#[tokio::test]
async fn dem_dong_thoi_du_tung_lan() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Arc::new(Throttle::new("demo", 100, Duration::from_secs(900)).unwrap());
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let (throttle, tenant) = (throttle.clone(), tenant.clone());
                tokio::spawn(async move { throttle.record(&tenant, "k").await })
            })
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(sql(&database, "SELECT CAST(count AS BIGINT) FROM demo_throttle").await, 8);
    })
    .await
    .unwrap();
}

/// Bắn đồng thời: không bao giờ quá `limit` lần được cho qua, và khoá bị chặn sau đó.
#[tokio::test]
async fn ban_dong_thoi_khong_vuot_gioi_han() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Arc::new(Throttle::new("demo", 5, Duration::from_secs(900)).unwrap());
        let tasks: Vec<_> = (0..40)
            .map(|_| {
                let (throttle, tenant) = (throttle.clone(), tenant.clone());
                tokio::spawn(async move { throttle.hit(&tenant, "k").await })
            })
            .collect();
        let mut allowed = 0;
        for task in tasks {
            if task.await.unwrap().unwrap().is_allowed() {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 5, "đúng `limit` lần, không hơn không kém");
        assert!(!throttle.check(&tenant, "k").await.unwrap().is_allowed());
    })
    .await
    .unwrap();
}

/// `take` cấp đủ khi còn, cấp phần còn lại khi thiếu, cấp 0 khi hết; cửa sổ mới cấp lại từ đầu.
#[tokio::test]
async fn take_cap_phan_con_lai_roi_het() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Throttle::new("demo", 10, Duration::from_secs(60)).unwrap();
        assert_eq!(throttle.take(&tenant, "key", 4).await.unwrap().granted, 4);
        assert_eq!(throttle.take(&tenant, "key", 4).await.unwrap().granted, 4);
        assert_eq!(throttle.take(&tenant, "key", 4).await.unwrap().granted, 2);
        let empty = throttle.take(&tenant, "key", 4).await.unwrap();
        assert_eq!(empty.granted, 0);
        assert!(empty.window_left <= Duration::from_secs(60), "{empty:?}");
        assert!(empty.window_left > Duration::from_secs(50), "{empty:?}");
        // Khoá khác không bị ảnh hưởng; `take` không đụng tới khoá chặn của `hit`.
        assert_eq!(throttle.take(&tenant, "other", 4).await.unwrap().granted, 4);
        assert!(throttle.check(&tenant, "key").await.unwrap().is_allowed());

        // Cửa sổ đã qua: đếm lại.
        let backend = database.write().get_database_backend();
        let old = "UPDATE demo_throttle SET window_started_at = '2000-01-01 00:00:00+00:00'";
        database
            .write()
            .execute_raw(autoxide_kernel::database::statement(backend, old, []))
            .await
            .unwrap();
        assert_eq!(throttle.take(&tenant, "key", 4).await.unwrap().granted, 4);
    })
    .await
    .unwrap();
}

/// Lấy lô đồng thời từ nhiều task (như nhiều máy chủ): tổng số lượt được cấp đúng bằng `limit`.
#[tokio::test]
async fn take_dong_thoi_khong_vuot_limit() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Arc::new(Throttle::new("demo", 25, Duration::from_secs(60)).unwrap());
        let tasks: Vec<_> = (0..20)
            .map(|_| {
                let (throttle, tenant) = (throttle.clone(), tenant.clone());
                tokio::spawn(async move { throttle.take(&tenant, "k", 3).await })
            })
            .collect();
        let mut granted = 0;
        for task in tasks {
            granted += task.await.unwrap().unwrap().granted;
        }
        assert_eq!(granted, 25);
    })
    .await
    .unwrap();
}

/// Hai khách cùng một khoá: đếm riêng, khách này bị chặn không làm khách kia bị chặn.
#[tokio::test]
async fn moi_khach_dem_rieng() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ours = TenantContext::default_on(database.clone());
        let theirs = TenantContext::new(
            TenantId::from_uuid(uuid::Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let throttle = Throttle::new("demo", 1, Duration::from_secs(900)).unwrap();
        assert!(throttle.hit(&ours, "email:ada").await.unwrap().is_allowed());
        assert!(!throttle.hit(&ours, "email:ada").await.unwrap().is_allowed());
        assert!(throttle.check(&theirs, "email:ada").await.unwrap().is_allowed());
        assert!(throttle.hit(&theirs, "email:ada").await.unwrap().is_allowed());
        throttle.clear(&theirs, "email:ada").await.unwrap();
        assert!(!throttle.check(&ours, "email:ada").await.unwrap().is_allowed(), "only theirs");
    })
    .await
    .unwrap();
}

/// Dọn qua handle của `db` (transaction ghi mọi khách, đường mới của module) theo lô: nhiều hơn một lô vẫn xoá hết dòng
/// cũ, không đụng dòng còn trong cửa sổ hay đang bị chặn.
#[tokio::test]
async fn don_qua_handle_theo_lo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let throttle = Throttle::new("demo", 2, Duration::from_secs(60))
            .unwrap()
            .with_lock(Duration::from_secs(600))
            .unwrap();
        throttle.record(&tenant, "seed").await.unwrap();
        // 2 500 dòng cũ thêm từ dòng mẫu (hơn hai lô 1 000), rồi đẩy cửa sổ của mọi dòng về quá khứ.
        let backend = database.write().get_database_backend();
        let many = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2500) \
                    INSERT INTO demo_throttle (tenant_id, key, count, window_started_at, locked_until) \
                    SELECT t.tenant_id, 'old-' || CAST(n.i AS TEXT), t.count, t.window_started_at, NULL \
                    FROM n CROSS JOIN demo_throttle t";
        database.write().execute_raw(autoxide_kernel::database::statement(backend, many, [])).await.unwrap();
        let old = "UPDATE demo_throttle SET window_started_at = '2000-01-01 00:00:00+00:00'";
        database.write().execute_raw(autoxide_kernel::database::statement(backend, old, [])).await.unwrap();
        // Còn trong cửa sổ, và đang bị chặn dù cửa sổ cũ: giữ lại.
        throttle.record(&tenant, "fresh").await.unwrap();
        for _ in 0..3 {
            let _ = throttle.hit(&tenant, "locked").await.unwrap();
        }
        let locked = "UPDATE demo_throttle SET window_started_at = '2000-01-01 00:00:00+00:00' \
                      WHERE locked_until IS NOT NULL";
        database.write().execute_raw(autoxide_kernel::database::statement(backend, locked, [])).await.unwrap();
        assert_eq!(sql(&database, "SELECT COUNT(*) FROM demo_throttle").await, 2503);

        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let before = Timestamp::now() - SignedDuration::from_hours(24);
        assert_eq!(throttle.purge(&write, before).await.unwrap(), 2501);
        assert_eq!(throttle.purge(&write, before).await.unwrap(), 0);
        write.commit().await.unwrap();
        assert_eq!(sql(&database, "SELECT COUNT(*) FROM demo_throttle").await, 2);
        assert!(!throttle.check(&tenant, "locked").await.unwrap().is_allowed());
    })
    .await
    .unwrap();
}
