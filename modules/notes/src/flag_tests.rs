//! Feature flag mẫu `notes.stats`: endpoint thử nghiệm chỉ trả lời khi flag bật cho người gọi — tắt thì 404 như chưa
//! có, quản trị khách bật cho khách mình thì chạy. Trên database gate đang chọn (gate chạy cả SQLite và Postgres).

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;

use crate::tests::rest;

#[tokio::test]
async fn endpoint_thu_nghiem_chi_chay_khi_flag_bat() {
    TestDatabase::run(async |test| {
        let root = root_of(DEFAULT_TENANT);
        let app = TestApp::builder(test)
            .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
            .member("boss", 0xb055, root, &[("kernel.flags.manage", Scope::Tenant)])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (status, created) = rest(
            &app,
            "POST",
            "",
            "ada",
            Some(json!({"title": "Đi chợ", "body": "Sữa, trứng, bánh mì."})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();

        // Flag mặc định tắt: endpoint như chưa có, lời báo bằng tiếng Việt.
        let (status, body) = rest(&app, "GET", &format!("/{id}/stats"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "feature_flag_off");
        assert!(body["detail"].as_str().unwrap().contains("notes.stats"), "{body}");

        // Quản trị khách bật cho khách mình.
        let answer = app
            .request(Method::PUT, "/api/v1/kernel/flags/notes.stats/tenant")
            .token("boss")
            .json(json!({"enabled": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let (status, body) = rest(&app, "GET", &format!("/{id}/stats"), "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"], json!({"words": 6, "characters": 26}));
        // Bật flag không mở được ghi chú ngoài phạm vi.
        let other = uuid::Uuid::now_v7();
        let (status, body) = rest(&app, "GET", &format!("/{other}/stats"), "ada", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "notes.note_not_found");
    })
    .await
    .unwrap();
}
