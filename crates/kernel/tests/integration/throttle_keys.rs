//! Bảng hạn mức (`<module>_throttle`) ở máy chủ thật (mô hình mối đe doạ 04/12): khoá đếm (IPv4, /64, số điện
//! thoại…) lưu dạng HMAC dưới khoá của máy chủ, không phải SHA-256 trơn — bản sao bảng không đoán ngược được; job
//! Lượt dọn hằng giờ của job worker dọn mọi bảng hạn mức của mọi module, giữ dòng còn trong cửa sổ hay đang bị
//! chặn. Chạy trên cả SQLite và Postgres.

use std::time::Duration;

use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::tenancy::migration::adopt;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::throttle::{Throttle, tenant_table, throttle_migration};
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Query};

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![
                throttle_migration("m0001_create_throttle", "demo"),
                adopt("m0002_tenancy", vec![tenant_table("demo")]),
            ]
        })
    }
}

async fn app(test: &TestDatabase, secret: &str) -> TestApp {
    TestApp::builder(test)
        .setting("AUTOXIDE_SECRET_KEY", secret)
        .module(Demo)
        .build()
        .await
        .unwrap()
}

/// Các khoá đã lưu của `demo_throttle`.
async fn stored(app: &TestApp) -> Vec<String> {
    let query =
        Query::select().column(Alias::new("key")).from(Alias::new("demo_throttle")).to_owned();
    let rows = app.database().read().query_all(&query).await.unwrap();
    rows.iter().map(|row| row.try_get::<String>("", "key").unwrap()).collect()
}

const SECRET_A: &str = "a-configured-secret-that-is-long-enough-0123";
const SECRET_B: &str = "another-configured-secret-long-enough-456789";

#[tokio::test]
async fn khoa_dem_bam_hmac_bang_khoa_may_chu() {
    let key = "otp-ip:203.0.113.7";
    let mut seen = Vec::new();
    for secret in [SECRET_A, SECRET_B] {
        TestDatabase::run(async |test| {
            let app = app(test, secret).await;
            let tenant = app.default_tenant();
            let throttle = Throttle::new("demo", 1, Duration::from_secs(600)).unwrap();
            assert!(throttle.hit(&tenant, key).await.unwrap().is_allowed());
            // Cùng khoá đếm chung một dòng: lượt thứ hai bị chặn.
            assert!(!throttle.hit(&tenant, key).await.unwrap().is_allowed());
            let keys = stored(&app).await;
            assert_eq!(keys.len(), 1, "{keys:?}");
            assert_ne!(keys[0], autoxide_kernel::secret::sha256(key), "not a plain SHA-256");
            assert!(!keys[0].contains("203.0.113"));
            seen.push(keys[0].clone());
        })
        .await
        .unwrap();
    }
    assert_ne!(seen[0], seen[1], "another server key gives another stored key");
}

#[tokio::test]
async fn kernel_don_moi_bang_han_muc() {
    TestDatabase::run(async |test| {
        let app = app(test, SECRET_A).await;
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let old = now - autoxide_kernel::time::Duration::from_hours(26);
        let soon = now + autoxide_kernel::time::Duration::from_hours(1);
        // (khoá, bắt đầu cửa sổ, chặn tới): cũ — xoá; cũ nhưng còn bị chặn — giữ; mới — giữ.
        for (key, started, locked) in
            [("old", old, None), ("locked", old, Some(soon)), ("new", now, None)]
        {
            let insert = Query::insert()
                .into_table(Alias::new("demo_throttle"))
                .columns(
                    ["tenant_id", "key", "count", "window_started_at", "locked_until"]
                        .map(Alias::new),
                )
                .values_panic([
                    tenant.id().as_uuid().into(),
                    key.into(),
                    1.into(),
                    started.into(),
                    locked.into(),
                ])
                .to_owned();
            app.database().write().execute(&insert).await.unwrap();
        }
        let worker = app.modules().worker(2).unwrap();
        for _ in 0..3 {
            worker.run_once().await.unwrap();
        }
        let mut keys = stored(&app).await;
        keys.sort();
        assert_eq!(keys, ["locked", "new"]);
    })
    .await
    .unwrap();
}

/// Cửa sổ dài hơn một ngày bị từ chối: kernel dọn dòng sau 25 giờ, nên cửa sổ dài hơn sẽ bị đếm lại sớm.
#[test]
fn cua_so_toi_da_mot_ngay() {
    assert!(Throttle::new("demo", 1, Duration::from_secs(24 * 3600)).is_ok());
    assert!(Throttle::new("demo", 1, Duration::from_secs(24 * 3600 + 1)).is_err());
}
