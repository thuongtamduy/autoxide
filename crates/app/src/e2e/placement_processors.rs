//! Sổ bên xử lý theo nơi lưu file THẬT của khách (G22 mục 5) trên `files` và `compliance` thật, cả SQLite và Postgres:
//! khách trên placement có kho riêng ở Amazon S3 thấy bên nhận "Amazon S3 (<vùng>)" ở Mỹ (dù placement đặt ở đâu);
//! người vận hành đổi kho của placement thì bên nhận đổi — khai báo cũ của khách hết hiệu lực, hồ sơ cũ không còn phủ.

use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::unstable::storage::{S3Location, StorageLocation};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

const PRIVACY: [&str; 2] = ["compliance.privacy.read", "compliance.privacy.manage"];

#[derive(serde::Serialize)]
struct Snapshot;

impl Job for Snapshot {
    const KIND: &'static str = "compliance.processors_snapshot";
}

async fn snapshot(app: &TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    JobQueue::new("compliance")
        .enqueue_database(&write, &Snapshot, EnqueueOptions::default())
        .await
        .unwrap();
    write.commit().await.unwrap();
    let worker = app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO);
    while worker.run_once().await.unwrap() > 0 {}
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app.request(method, &format!("/api/v1/compliance{uri}")).token("owner");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

async fn storage_row(app: &TestApp) -> Value {
    let (status, listed) = call(app, Method::GET, "/processors", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == "files.storage")
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn kho_rieng_cua_placement_vao_so_va_doi_kho_thi_khai_bao_het_hieu_luc() {
    TestDatabase::run(async |test| {
        let root = std::env::temp_dir().join(format!("autoxide-placement-{}", uuid::Uuid::now_v7()));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_FILES_DIR", root.join("shared").to_str().unwrap())
            .tenant_dedicated("b")
            .user_in("b", "owner", 7, &PRIVACY)
            .module(autoxide_files::module())
            .module(autoxide_compliance::module())
            .build()
            .await
            .unwrap();
        let amazon = |region: &str| StorageLocation::S3(S3Location::new("acme-files", region));
        app.set_placement_storage("b", Some(amazon("us-east-1")), true).await.unwrap();
        snapshot(&app).await;
        let found = storage_row(&app).await;
        assert_eq!(
            (found["name"].as_str(), found["country"].as_str(), found["abroad"].as_bool()),
            (Some("Amazon S3 (us-east-1)"), Some("US"), Some(true)),
            "{found}"
        );

        // Khách khai (đè nước, có ghi chú) và ghi hồ sơ nêu bên này.
        let declared = json!({"country": "VN", "note": "Our contract with the operator says the bucket is in Vietnam."});
        let (status, body) = call(&app, Method::PUT, "/processors/files.storage", Some(declared)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let submitted = autoxide_kernel::time::Timestamp::now().to_rfc3339();
        let filing = json!({"kind": "initial", "submitted_at": submitted, "processor_keys": ["files.storage"]});
        let (status, body) = call(&app, Method::POST, "/transfer-filings", Some(filing)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(storage_row(&app).await["filed"], true);

        // Người vận hành đổi kho sang vùng khác: bên nhận khác.
        app.set_placement_storage("b", Some(amazon("eu-west-1")), true).await.unwrap();
        snapshot(&app).await;
        let found = storage_row(&app).await;
        assert_eq!(found["name"], "Amazon S3 (eu-west-1)", "{found}");
        assert_eq!(
            (found["declaration_stale"].as_bool(), found["stale_reason"].as_str()),
            (Some(true), Some("processor_changed")),
            "{found}"
        );
        assert_eq!((found["abroad"].as_bool(), found["filed"].as_bool()), (Some(true), Some(false)), "{found}");
        assert!(found["filing_due_at"].is_string(), "{found}");
    })
    .await
    .unwrap();
}
