//! Đọc có trần thời gian (`Sql::within`): database dừng câu khi quá trần và khi người gọi thôi chờ; lỗi nhận ra
//! bằng mã của database (không bằng đồng hồ); mọi kết nối của pool dùng lại được ngay sau đó. Cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use autoxide_kernel::unstable::db::SqlQueries as _;
use std::time::{Duration, Instant};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::db::is_query_timeout;
use autoxide_kernel::unstable::tenancy::TenantStatus;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::all_tenants;
use uuid::Uuid;

async fn open(test: &TestDatabase) -> (Database, TenantContext) {
    open_with(test, vec![]).await
}

async fn open_with(
    test: &TestDatabase,
    mut settings: Vec<(&str, &str)>,
) -> (Database, TenantContext) {
    settings.push(("DATABASE_URL", test.url()));
    let source = ConfigSource::from_pairs(settings);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    let tenant = TenantContext::new(
        TenantId::from_uuid(Uuid::from_u128(0xA)),
        "ta".to_owned(),
        "Tenant A".to_owned(),
        TenantStatus::Active,
        database.clone(),
    );
    (database, tenant)
}

/// Câu chạy rất lâu nếu không bị dừng (hàng phút), có `:tenant` như mọi câu viết tay trên handle của khách.
fn slow(backend: DatabaseBackend, marker: &str) -> String {
    match backend {
        DatabaseBackend::Postgres => {
            format!("SELECT :tenant::uuid FROM pg_sleep(120) /* {marker} */")
        }
        _ => format!(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 4000000000) \
             SELECT :tenant FROM c WHERE x = 3999999999 /* {marker} */"
        ),
    }
}

/// Câu nhanh qua handle của khách: đúng khách, đúng kết quả.
async fn quick(tenant: &TenantContext) {
    let rows: Vec<(Uuid,)> = tenant
        .db()
        .read()
        .sql("SELECT :tenant")
        .within(Duration::from_secs(5))
        .all()
        .await
        .unwrap();
    assert_eq!(rows, vec![(tenant.id().as_uuid(),)]);
}

#[tokio::test]
async fn cau_qua_tran_bi_database_dung_va_pool_dung_lai_duoc() {
    TestDatabase::run(async |test| {
        let (database, tenant) = open(test).await;
        let backend = database.backend();
        quick(&tenant).await;

        let started = Instant::now();
        let error = tenant
            .db()
            .read()
            .sql(&slow(backend, "kernel-within-limit"))
            .within(Duration::from_millis(300))
            .all::<(Uuid,)>()
            .await
            .unwrap_err();
        assert!(is_query_timeout(&error), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());

        // Sau khi bị dừng: nhiều câu bình thường (đi qua mọi kết nối của pool) vẫn đúng, không câu nào bị dừng nhầm
        // (SQLite: handler đã gỡ; Postgres: `statement_timeout` chỉ trong transaction).
        for _ in 0..12 {
            quick(&tenant).await;
            let count: Vec<(i64,)> = tenant
                .db()
                .read()
                .sql("SELECT CAST(COUNT(*) AS BIGINT) FROM (SELECT :tenant) t")
                .all()
                .await
                .unwrap();
            assert_eq!(count, vec![(1,)]);
        }

        // Câu ghi không có trần: `within` trên transaction ghi là lỗi, không âm thầm bỏ qua.
        let tx = tenant.db().begin_write().await.unwrap();
        assert!(
            tx.sql("SELECT :tenant").within(Duration::from_secs(1)).all::<(Uuid,)>().await.is_err()
        );
        tx.rollback().await.unwrap();
    })
    .await
    .unwrap();
}

/// Trần rất ngắn (máy bận cũng vậy: mở transaction và câu phụ của kernel ăn gần hết trần): kết quả chỉ có thể là
/// dòng đúng hoặc `db.query_timeout` — không bao giờ lỗi nội bộ mang mã 57014 thô từ câu phụ của kernel.
#[tokio::test]
async fn tran_rat_ngan_chi_tra_ket_qua_hoac_query_timeout() {
    TestDatabase::run(async |test| {
        let (_database, tenant) = open(test).await;
        for round in 0..600u64 {
            let limit = Duration::from_micros(200 + (round % 40) * 100);
            let result =
                tenant.db().read().sql("SELECT :tenant").within(limit).all::<(Uuid,)>().await;
            match result {
                Ok(rows) => assert_eq!(rows, vec![(tenant.id().as_uuid(),)]),
                Err(error) => assert!(is_query_timeout(&error), "{limit:?}: {error:?}"),
            }
        }
        quick(&tenant).await;
    })
    .await
    .unwrap();
}

/// Người gọi thôi chờ (future bị drop, như request bị huỷ): câu dừng thật ở database, không chạy tiếp tới trần.
#[tokio::test]
async fn nguoi_goi_thoi_cho_thi_cau_dung_that() {
    TestDatabase::run(async |test| {
        let (database, tenant) = open(test).await;
        let backend = database.backend();
        quick(&tenant).await;
        let marker = "kernel-within-dropped";
        let read = tenant.db().read();
        // `Box::pin`: chờ câu qua `as_mut()` mà future vẫn còn sống sau khi hết 500 ms, rồi mới drop nó.
        let mut running = Box::pin(
            read.sql(&slow(backend, marker)).within(Duration::from_secs(600)).all::<(Uuid,)>(),
        );
        assert!(tokio::time::timeout(Duration::from_millis(500), running.as_mut()).await.is_err());
        // Số kết nối đang mở của pool đọc SQLite lúc câu còn giữ kết nối của nó. Đo ở đây, không đo trước khi chạy:
        // kết nối của câu nhanh trước đó về pool bằng một task riêng (sqlx ping rồi mới xếp vào hàng rảnh), máy bận
        // thì nó chưa rảnh kịp và câu chậm mở kết nối mới — số đếm lúc trước khi chạy khi đó không còn là mốc.
        let sqlite_open = (backend == DatabaseBackend::Sqlite)
            .then(|| database.read().get_sqlite_connection_pool().size());
        drop(running);

        // Dưới 5 giây: sqlx bỏ chờ đóng kết nối sau 5 giây (`CLOSE_ON_DROP_TIMEOUT`) dù câu còn chạy, nên chỉ câu đã
        // dừng thật mới làm kết nối đóng trước trần này.
        let deadline = Instant::now() + Duration::from_secs(3);
        match backend {
            DatabaseBackend::Postgres => {
                // Không còn tiến trình nào chạy câu mang dấu (dấu ghép lúc chạy để câu đếm không tự khớp chính nó).
                let watch = all_tenants(&database);
                loop {
                    let active: Vec<(i64,)> = watch
                        .read()
                        .sql(
                            "SELECT CAST(COUNT(*) AS BIGINT) FROM pg_stat_activity \
                             WHERE state = 'active' AND query LIKE '%' || :marker || '%' \
                             AND pid <> pg_backend_pid()",
                        )
                        .bind("marker", marker.to_owned())
                        .all()
                        .await
                        .unwrap();
                    if active == vec![(0,)] {
                        break;
                    }
                    assert!(Instant::now() < deadline, "the dropped query still runs");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            _ => {
                // Kết nối của câu bị huỷ được đóng (không trả về pool); sqlx chỉ giảm số kết nối của pool khi đóng
                // xong — tức là khi SQLite đã dừng câu. Câu không dừng thì kết nối kẹt hàng phút.
                let pool = database.read().get_sqlite_connection_pool();
                let open_before = sqlite_open.unwrap();
                loop {
                    if pool.size() < open_before {
                        break;
                    }
                    assert!(Instant::now() < deadline, "the dropped query still runs");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
        for _ in 0..12 {
            quick(&tenant).await;
        }
    })
    .await
    .unwrap();
}

/// Pool đọc đầy (mọi kết nối đang bận): đọc có trần không chờ hết thời gian chờ của pool mà trả quá hạn đúng trần —
/// chờ kết nối cũng tính vào trần. Trả kết nối xong thì đọc lại được.
#[tokio::test]
async fn pool_day_thi_cho_ket_noi_tinh_vao_tran() {
    TestDatabase::run(async |test| {
        use sea_orm::TransactionTrait as _;
        let (database, tenant) = open(test).await;
        let size = database.read_pool_size();
        assert!(size >= 1);
        // Giữ mọi kết nối của pool đọc (mỗi transaction đọc giữ một kết nối).
        let mut held = Vec::new();
        for _ in 0..size {
            held.push(database.read().begin().await.unwrap());
        }
        let started = Instant::now();
        let refused = tenant
            .db()
            .read()
            .sql("SELECT :tenant")
            .within(Duration::from_millis(300))
            .all::<(Uuid,)>()
            .await
            .unwrap_err();
        assert!(is_query_timeout(&refused), "{refused:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        for transaction in held {
            transaction.rollback().await.unwrap();
        }
        quick(&tenant).await;
    })
    .await
    .unwrap();
}

/// Pool đọc đầy lâu hơn thời gian chờ chung của pool, mà trần của câu còn dài: lỗi tạm `database_busy` (503, có `Retry-After`) như
/// mọi câu khác, không phải lỗi nội bộ. Trả kết nối xong thì đọc lại được.
#[tokio::test]
async fn het_han_cho_ket_noi_cua_pool_la_database_busy() {
    TestDatabase::run(async |test| {
        use sea_orm::TransactionTrait as _;
        let (database, tenant) =
            open_with(test, vec![("AUTOXIDE_DATABASE_WAIT_SECONDS", "1")]).await;
        let mut held = Vec::new();
        for _ in 0..database.read_pool_size() {
            held.push(database.read().begin().await.unwrap());
        }
        let read = tenant.db().read();
        let read = read.sql("SELECT :tenant").within(Duration::from_secs(600));
        let busy = read.all::<(Uuid,)>().await.unwrap_err();
        assert_eq!((busy.kind().status(), busy.code()), (503, "database_busy"), "{busy:?}");
        assert!(busy.retry_after().is_some());
        for transaction in held {
            transaction.rollback().await.unwrap();
        }
        quick(&tenant).await;
    })
    .await
    .unwrap();
}
