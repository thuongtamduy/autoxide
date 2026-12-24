//! Xuất CSV sổ yêu cầu và sổ sự cố: cùng quyền với danh sách, đủ dòng, không có địa chỉ nhận tin.

use std::sync::Arc;

use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::json;

use super::{ALL, rest};

/// Xuất bằng `who`: lỗi lúc tạo, hay file đã tải.
async fn export(app: &TestApp, who: &str, exporter: &str) -> (StatusCode, String) {
    let body = json!({"exporter": exporter});
    let created = app.post("/api/v1/kernel/exports").token(who).json(body).send().await.unwrap();
    if created.status_code() != StatusCode::CREATED {
        return (created.status_code(), created.text());
    }
    while app.run_jobs().await.unwrap() > 0 {}
    let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/kernel/exports/{id}/download");
    let file = app.get(&path).token(who).send().await.unwrap();
    (file.status_code(), file.text())
}

#[tokio::test]
async fn xuat_so_yeu_cau_va_so_su_co() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("dpo", super::DPO, &ALL)
            .user("reader", 0x4ead, &["privacy.requests.read"])
            .module(crate::module())
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .publish_users()
            .build()
            .await
            .unwrap();
        let body = json!({"kind": "email", "value": "guest@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let id = found["data"]["id"].as_str().unwrap();
        for details in ["First", "Second"] {
            let body = json!({
                "user_id": id, "kind": "access", "channel": "paper", "details": details,
                "contact_email": "guest@example.com",
            });
            let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        let body = json!({
            "title": "Lost laptop", "description": "Stolen", "severity": "high", "contact": "DPO",
            "data_kinds": ["email", "phone"],
        });
        let (status, body) = rest(&app, "POST", "/breaches", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let (status, file) = export(&app, "reader", "privacy.requests").await;
        assert_eq!(status, StatusCode::OK, "{file}");
        assert_eq!(file.trim().lines().count(), 3, "{file}");
        assert!(file.find("First").unwrap() < file.find("Second").unwrap(), "cũ trước: {file}");
        assert!(!file.contains("guest@example.com"), "{file}");
        let (status, file) = export(&app, "reader", "privacy.breaches").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{file}");
        let (status, file) = export(&app, "dpo", "privacy.breaches").await;
        assert_eq!(status, StatusCode::OK, "{file}");
        assert!(file.contains("Lost laptop") && file.contains("\"email,phone\""), "{file}");
    })
    .await
    .unwrap();
}
