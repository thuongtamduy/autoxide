//! Thông báo xử lý dữ liệu đọc được không cần đăng nhập (Luật 91/2025/QH15 Điều 9 khoản 2: đồng ý chỉ có hiệu
//! lực khi biết rõ — người không có tài khoản cũng phải đọc được điều họ đồng ý): chỉ chữ, phiên bản, cờ nhạy cảm; mục đích tắt hay
//! không có là 404; theo khách của request.

use autoxide_kernel::privacy::{ConsentChannel, Subject, SubjectConsent, SubjectConsents};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{ALL, app, purpose, rest};

/// `GET /api/v1/privacy/notices/{key}` không token, ở khách `tenant` (mặc định: khách mặc định).
async fn read(app: &TestApp, tenant: Option<&str>, key: &str) -> (StatusCode, Value) {
    let mut request = app.request(Method::GET, &format!("/api/v1/privacy/notices/{key}"));
    if let Some(tenant) = tenant {
        request = request.header("autoxide-tenant", tenant);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn doc_thong_bao_khong_can_dang_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "newsletter").await;
        let id = created["id"].as_str().unwrap().to_owned();

        let (status, body) = read(&app, None, "newsletter").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Chỉ đúng năm trường: không ID, tên nội bộ, loại dữ liệu hay mốc giờ.
        assert_eq!(
            body,
            json!({"data": {
                "purpose": "newsletter",
                "version": 1,
                "text": "We send offers to your email. Controller: Example Co. You may withdraw at any time.",
                "sensitive": false,
                "legal_basis": "consent",
            }})
        );

        // Phiên bản mới: trả bản đang dùng; người không tài khoản đồng ý đúng phiên bản đó qua hợp đồng.
        let notice = json!({"text": "We send offers and surveys. Controller: Example Co.", "sensitive": true});
        let (status, _) = rest(&app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(notice)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (_, body) = read(&app, None, "newsletter").await;
        assert_eq!((body["data"]["version"].as_i64(), body["data"]["sensitive"].as_bool()), (Some(2), Some(true)));
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let tenant = app.default_tenant();
        let current = consents.current_notice(&tenant, "newsletter").await.unwrap();
        assert_eq!((current.version, current.sensitive), (2, true));
        assert_eq!(current.text, body["data"]["text"].as_str().unwrap());
        let guest = Subject::Email("guest@example.com".to_owned());
        let consent = SubjectConsent::grant("newsletter", current.version, ConsentChannel::Web);
        assert!(consents.record_subject_consent(&tenant, &guest, consent).await.unwrap());

        // Không có khoá: 404.
        let (status, problem) = read(&app, None, "nope").await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("privacy.purpose_not_found")));
        // Mục đích tắt: 404, như không có.
        let (status, _) = rest(&app, "PATCH", &format!("/purposes/{id}"), "dpo", Some(json!({"active": false}))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) = read(&app, None, "newsletter").await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::NOT_FOUND, Some("privacy.purpose_not_found")));
        let error = consents.current_notice(&tenant, "newsletter").await.unwrap_err();
        assert_eq!(error.code(), "privacy.purpose_not_found");
        // Đổi khoá rồi bật lại: thông báo đang dùng nói về khoá cũ, chưa đồng ý được — 404 tới khi đăng bản mới.
        let renamed = json!({"key": "offers"});
        let (status, _) = rest(&app, "PATCH", &format!("/purposes/{id}"), "dpo", Some(renamed)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = rest(&app, "PATCH", &format!("/purposes/{id}"), "dpo", Some(json!({"active": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(read(&app, None, "offers").await.0, StatusCode::NOT_FOUND);
        let notice = json!({"text": "We send offers. Controller: Example Co."});
        let (status, _) = rest(&app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(notice)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = read(&app, None, "offers").await;
        assert_eq!((status, body["data"]["version"].as_i64()), (StatusCode::OK, Some(3)), "{body}");
    })
    .await
    .unwrap();
}

/// Khách này không đọc được thông báo của khách kia.
#[tokio::test]
async fn thong_bao_theo_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"key": "newsletter", "name": "Offers", "notice": "Offers by email. Controller: One Co."});
        let (status, _) = rest(&app, "POST", "/purposes", "dpo-one", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, body) = read(&app, Some("one"), "newsletter").await;
        assert_eq!((status, body["data"]["version"].as_i64()), (StatusCode::OK, Some(1)), "{body}");
        let (status, _) = read(&app, Some("two"), "newsletter").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
