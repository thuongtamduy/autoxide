//! Health check trên database đang chọn (gate chạy cả SQLite và Postgres).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
// Clippy chỉ tự miễn cho hàm `#[test]`, không miễn cho hàm phụ, nên khai ở đây.
// Trong `src/` thì KHÔNG được khai dòng này (`cargo xtask check` chặn).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::http::Api;
use autoxide_testkit::TestDatabase;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

async fn start(database: &TestDatabase) -> (Api, Database) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let config = reader.finish(config).unwrap().0;
    let db = Database::connect(&config.database).await.unwrap();
    let api = autoxide_kernel::unstable::http::build(
        &config.http,
        autoxide_kernel::host::http::health_routes(
            db.clone(),
            autoxide_kernel::host::http::Draining::default(),
        ),
        Vec::new(),
        autoxide_kernel::unstable::http::Extras::default(),
    );
    (api, db)
}

async fn get(api: &Api, path: &str) -> (StatusCode, String, serde_json::Value) {
    let request = Request::builder().uri(path).body(Body::empty()).unwrap();
    let response = api.router.clone().into_axum().oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response.headers()[header::CONTENT_TYPE].to_str().unwrap().to_owned();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, content_type, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn song_va_san_sang_khi_database_tra_loi() {
    TestDatabase::run(async |database| {
        let (api, _db) = start(database).await;
        let ok = serde_json::json!({"data": {"status": "ok"}});

        assert_eq!(
            get(&api, "/health/live").await,
            (StatusCode::OK, "application/json".to_owned(), ok.clone())
        );
        assert_eq!(
            get(&api, "/health/ready").await,
            (StatusCode::OK, "application/json".to_owned(), ok)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn database_khong_tra_loi_thi_chua_san_sang_nhung_van_song() {
    TestDatabase::run(async |database| {
        let (api, db) = start(database).await;
        // Đóng pool: mọi bản sao của `Database` dùng chung pool nên route health
        // check cũng mất kết nối, như khi database thật ngừng trả lời.
        db.close().await.unwrap();

        let (status, content_type, body) = get(&api, "/health/ready").await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(content_type, "application/problem+json");
        assert_eq!(body["code"], "not_ready");
        assert_eq!(body["status"], 503);
        // Client không thấy chi tiết lỗi của database.
        let detail = body["detail"].as_str().unwrap();
        assert_eq!(
            detail,
            "The service cannot handle requests right now: the database is not answering."
        );

        // Tiến trình vẫn sống: không được khởi động lại chỉ vì database tạm mất.
        assert_eq!(get(&api, "/health/live").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn health_check_co_trong_tai_lieu_openapi() {
    TestDatabase::run(async |database| {
        let (api, _db) = start(database).await;

        let document = serde_json::to_value(&api.openapi).unwrap();

        let live = &document["paths"]["/health/live"]["get"];
        assert_eq!(live["tags"], serde_json::json!(["health"]));
        assert_eq!(live["operationId"], "health_live");
        assert_eq!(live["summary"], "Liveness probe: is the process running?");
        assert!(document["paths"]["/health/ready"]["get"]["responses"]["503"].is_object());
        assert_eq!(autoxide_kernel::unstable::http::lint(&api.openapi), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dang_tat_thi_chua_san_sang_nhung_van_song() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let config = reader.finish(config).unwrap().0;
        let db = Database::connect(&config.database).await.unwrap();
        let draining = autoxide_kernel::host::http::Draining::default();
        let api = autoxide_kernel::unstable::http::build(
            &config.http,
            autoxide_kernel::host::http::health_routes(db.clone(), draining.clone()),
            Vec::new(),
            autoxide_kernel::unstable::http::Extras::default(),
        );
        assert_eq!(get(&api, "/health/ready").await.0, StatusCode::OK);

        draining.start();
        let (status, content_type, body) = get(&api, "/health/ready").await;

        assert!(draining.is_draining());
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(content_type, "application/problem+json");
        assert_eq!(body["code"], "shutting_down");
        // Kết quả "sẵn sàng" vừa hỏi còn trong bộ nhớ đệm, nhưng không được che việc đang tắt.
        assert_eq!(get(&api, "/health/live").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_chu_tra_ten_phien_ban_va_duong_dan() {
    TestDatabase::run(async |database| {
        let (api, _db) = start(database).await;

        let (status, content_type, body) = get(&api, "/").await;

        assert_eq!((status, content_type.as_str()), (StatusCode::OK, "application/json"));
        assert_eq!(
            body,
            serde_json::json!({"data": {
                "name": "Autoxide",
                "version": env!("CARGO_PKG_VERSION"),
                "openapi": "/api/v1/openapi.json",
                // Trang xem API tắt mặc định; không có module xác thực thì không có MCP.
                "docs": null,
                "mcp": null,
                "llms": "/llms.txt",
                "health": "/health/ready",
            }})
        );
        let document = serde_json::to_value(&api.openapi).unwrap();
        assert_eq!(document["paths"]["/"]["get"]["operationId"], "home");
        assert_eq!(autoxide_kernel::unstable::http::lint(&api.openapi), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_chu_co_link_trang_xem_api_khi_bat() {
    TestDatabase::run(async |database| {
        let source = ConfigSource::from_pairs([
            ("DATABASE_URL", database.url()),
            ("AUTOXIDE_HTTP_API_DOCS", "true"),
        ]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let config = reader.finish(config).unwrap().0;
        let db = Database::connect(&config.database).await.unwrap();
        let api = autoxide_kernel::unstable::http::build(
            &config.http,
            autoxide_kernel::host::http::health_routes(
                db.clone(),
                autoxide_kernel::host::http::Draining::default(),
            ),
            Vec::new(),
            autoxide_kernel::unstable::http::Extras::default(),
        );

        let (status, _, body) = get(&api, "/").await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["docs"], "/api/docs");
    })
    .await
    .unwrap();
}

/// Bản sao đọc hỏng: readiness vẫn 200 (chỉ database chính quyết định), bản sao được báo qua `ping_read_replica`.
#[tokio::test]
async fn ban_sao_doc_hong_thi_van_san_sang() {
    TestDatabase::run(async |database| {
        let (api, db) = start(database).await;
        // Không có bản sao riêng: không có gì để hỏi.
        assert!(db.ping_read_replica().await.is_none());

        database.break_read_replica(&db).await.unwrap();

        assert!(db.ping_read_replica().await.is_some_and(|answer| answer.is_err()));
        db.ping().await.unwrap();
        assert_eq!(get(&api, "/health/ready").await.0, StatusCode::OK);
        assert_eq!(get(&api, "/health/live").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Hỏi bản sao ở nền: bản sao hỏng thì `observe` báo hỏng (đổi trạng thái chỉ log một lần), hỏi quá thời hạn
/// (bản sao treo, không trả lời) cũng tính là hỏng; không có bản sao thì không có gì để hỏi.
#[tokio::test]
async fn hoi_ban_sao_o_nen_ke_ca_khi_ban_sao_treo() {
    TestDatabase::run(async |database| {
        let (api, db) = start(database).await;
        let mut was_up = true;
        assert_eq!(
            autoxide_kernel::host::http::observe_replica(&db, Duration::from_secs(2), &mut was_up)
                .await,
            None
        );

        database.break_read_replica(&db).await.unwrap();
        assert_eq!(
            autoxide_kernel::host::http::observe_replica(&db, Duration::from_secs(2), &mut was_up)
                .await,
            Some(false)
        );
        assert!(!was_up);
        // Hết thời hạn trước khi bản sao kịp trả lời: như bản sao treo.
        let mut was_up = true;
        let answer =
            autoxide_kernel::host::http::observe_replica(&db, Duration::ZERO, &mut was_up).await;
        assert_eq!(answer, Some(false));
        // Readiness không bao giờ chờ bản sao.
        let started = std::time::Instant::now();
        assert_eq!(get(&api, "/health/ready").await.0, StatusCode::OK);
        assert!(started.elapsed() < Duration::from_secs(1));
    })
    .await
    .unwrap();
}
