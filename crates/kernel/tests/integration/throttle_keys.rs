//! Bảng hạn mức (`<module>_throttle`) ở máy chủ thật (mô hình mối đe doạ 04/12): khoá đếm (IPv4, /64, số điện
//! thoại…) lưu dạng HMAC dưới khoá của máy chủ, không phải SHA-256 trơn — bản sao bảng không đoán ngược được; job
//! Lượt dọn hằng giờ của job worker dọn mọi bảng hạn mức của mọi module, giữ dòng còn trong cửa sổ hay đang bị
//! chặn. Chạy trên cả SQLite và Postgres.

use std::time::Duration;

use autoxide_kernel::migration::HelperTable;
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::throttle::Throttle;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Query};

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
                        &[HelperTable::Throttle],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "demo",
                        &[HelperTable::Throttle],
                    );
                },
            )]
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

/// Module có cả bảng job lẫn bảng hạn mức, cho test dọn hằng giờ: bảng job của nó bị xoá thì bước dọn job lỗi.
struct Sweeper;

struct Nothing;

#[async_trait::async_trait]
impl autoxide_kernel::job::JobHandler for Nothing {
    async fn run(
        &self,
        _job: &autoxide_kernel::job::JobContext,
    ) -> Result<(), autoxide_kernel::error::Error> {
        Ok(())
    }
}

impl Module for Sweeper {
    fn manifest(&self) -> Manifest {
        Manifest::new("sweeper", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_throttle",
                |plan| {
                    autoxide_kernel::migration::helper_tables(
                        plan,
                        "sweeper",
                        &[HelperTable::Jobs, HelperTable::Throttle, HelperTable::AntispamNonces],
                    );
                },
                |plan| {
                    autoxide_kernel::migration::drop_helper_tables(
                        plan,
                        "sweeper",
                        &[HelperTable::Jobs, HelperTable::Throttle, HelperTable::AntispamNonces],
                    );
                },
            )]
        })
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        let job = autoxide_kernel::job::JobRegistration::new(
            "sweeper.noop",
            std::sync::Arc::new(Nothing),
        );
        context.job(job)
    }
}

/// Dọn hằng giờ: một bước lỗi (bảng job của một module mất) chỉ ghi log, không bỏ bước dọn bộ đếm hạn mức của database
/// đó. Trước đây lỗi của bước dọn job thoát sớm, bộ đếm cũ ở lại tới khi bước kia hết lỗi.
#[tokio::test]
async fn buoc_don_job_loi_khong_chan_don_bo_dem() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Sweeper).build().await.unwrap();
        let tenant = app.default_tenant();
        let old = Timestamp::now() - autoxide_kernel::time::Duration::from_hours(26);
        let hour = autoxide_kernel::time::Duration::from_hours(1);
        let insert = Query::insert()
            .into_table(Alias::new("sweeper_throttle"))
            .columns(["tenant_id", "key", "count", "window_started_at"].map(Alias::new))
            .values_panic([tenant.id().as_uuid().into(), "old".into(), 1.into(), old.into()])
            .to_owned();
        app.database().write().execute(&insert).await.unwrap();
        // Token form đã dùng: quá hạn thì dọn, còn hạn thì giữ (xoá sớm là token dùng lại được).
        for (hash, expires_at) in [("expired", old), ("valid", Timestamp::now() + hour)] {
            let insert = Query::insert()
                .into_table(Alias::new("sweeper_antispam_nonces"))
                .columns(["tenant_id", "nonce_hash", "expires_at"].map(Alias::new))
                .values_panic([tenant.id().as_uuid().into(), hash.into(), expires_at.into()])
                .to_owned();
            app.database().write().execute(&insert).await.unwrap();
        }
        app.database().write().execute_unprepared("DROP TABLE sweeper_jobs").await.unwrap();

        // Lượt chạy vẫn lỗi (không nhận được job của bảng đã mất), nhưng sau bước dọn.
        let worker = app.modules().worker(2).unwrap();
        assert!(worker.run_once().await.is_err());

        let query = Query::select()
            .column(Alias::new("key"))
            .from(Alias::new("sweeper_throttle"))
            .to_owned();
        let rows = app.database().read().query_all(&query).await.unwrap();
        assert!(rows.is_empty(), "bộ đếm cũ phải được dọn dù bước dọn job lỗi");
        let query = Query::select()
            .column(Alias::new("nonce_hash"))
            .from(Alias::new("sweeper_antispam_nonces"))
            .to_owned();
        let rows = app.database().read().query_all(&query).await.unwrap();
        let kept: Vec<String> =
            rows.iter().map(|row| row.try_get("", "nonce_hash").unwrap()).collect();
        assert_eq!(kept, ["valid"]);
    })
    .await
    .unwrap();
}

/// Cửa sổ dài hơn một ngày bị từ chối: kernel dọn dòng sau 25 giờ, nên cửa sổ dài hơn sẽ bị đếm lại sớm.
#[test]
fn cua_so_toi_da_mot_ngay() {
    assert!(Throttle::new("demo", 1, Duration::from_secs(24 * 3600)).is_ok());
    assert!(Throttle::new("demo", 1, Duration::from_secs(24 * 3600 + 1)).is_err());
    // Cửa sổ hay thời gian chặn bằng 0: giới hạn không bao giờ chặn ai, nên là lỗi thay vì im lặng.
    assert!(Throttle::new("demo", 1, Duration::ZERO).is_err());
    let throttle = Throttle::new("demo", 1, Duration::from_secs(60)).unwrap();
    assert!(throttle.with_lock(Duration::ZERO).is_err());
}
