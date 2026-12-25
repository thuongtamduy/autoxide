//! Exporter mẫu `notes.notes` qua khung xuất của kernel (`/api/v1/kernel/exports`): file đúng bằng những gì danh sách
//! REST cho người đó xem (phạm vi `own`: chỉ ghi chú của mình), nhập lại được, khách khác không tải được. Trên database
//! gate đang chọn (gate chạy cả SQLite và Postgres).

use std::sync::Arc;

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::storage::Storage;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::tests::rest;

const BASE: &str = "/api/v1/kernel/exports";

async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

/// Xuất bằng `who`, chạy job, trả đường dẫn tải và nội dung file.
async fn export(app: &TestApp, who: &str, filters: Value) -> (String, String) {
    let body = json!({"exporter": "notes.notes", "filters": filters});
    let created = app.post(BASE).token(who).json(body);
    let created = created.send().await.unwrap();
    assert_eq!(created.status_code(), StatusCode::CREATED, "{}", created.text());
    drain(app).await;
    let path = format!("{BASE}/{}/download", created.json()["data"]["id"].as_str().unwrap());
    let file = app.get(&path).token(who).send().await.unwrap();
    assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());
    (path, file.text())
}

#[tokio::test]
async fn xuat_dung_pham_vi_va_nhap_lai_duoc() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let own = [("notes.read", Scope::Own), ("notes.write", Scope::Own)];
        let app = TestApp::builder(test)
            .member("ada", 0xada, root, &own)
            .member("bob", 0xb0b, root, &own)
            .member("cy", 0xc4, root, &own)
            .module(crate::module())
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .tenant("beta")
            .user_in("beta", "eve", 0xe7e, &["notes.read", "kernel.exports.manage"])
            .publish_users()
            .build()
            .await
            .unwrap();
        for (who, title) in [("ada", "=1+1"), ("ada", "Đi chợ, mua sữa"), ("bob", "Riêng của Bob")]
        {
            let body = json!({"title": title, "body": "-x"});
            let (status, answer) = rest(&app, "POST", "", who, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{answer}");
        }
        let (path, file) = export(&app, "ada", json!({})).await;
        assert!(file.contains("'=1+1,'-x,") && file.contains("\"Đi chợ, mua sữa\""), "{file}");
        assert!(!file.contains("Bob"), "{file}");
        // Lọc theo tiêu đề, bỏ dấu: chỉ trong ghi chú của mình.
        let (_, found) = export(&app, "ada", json!({"q": "di cho"})).await;
        assert_eq!(found.lines().count(), 2, "{found}");
        let (_, found) = export(&app, "ada", json!({"q": "bob"})).await;
        assert_eq!(found.lines().count(), 1, "{found}");
        for who in ["bob", "eve"] {
            let answer = app.get(&path).token(who).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{who}: {}", answer.text());
        }

        // Người khác nhập lại file đó: đúng tiêu đề và nội dung cũ (cột `created_at` importer không có thì bỏ qua).
        let answer = app
            .request(Method::POST, "/api/v1/kernel/imports?importer=notes.notes")
            .token("cy")
            .bytes(file)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        drain(&app).await;
        let (_, page) = rest(&app, "GET", "?order=asc", "cy", None).await;
        let notes = page["data"].as_array().unwrap();
        assert_eq!(notes.len(), 2, "{page}");
        assert_eq!((&notes[0]["title"], &notes[0]["body"]), (&json!("=1+1"), &json!("-x")));
        assert_eq!(notes[1]["title"], "Đi chợ, mua sữa");
    })
    .await
    .unwrap();
}
