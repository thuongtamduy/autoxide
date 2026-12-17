//! `Location` của các lần tạo trả 201 trỏ đúng bản ghi vừa tạo, và người nhận đọc được nó — trên database gate đang
//! chọn.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::{Method, StatusCode};
use serde_json::json;

use super::{app, purpose, rest};

#[tokio::test]
async fn dang_thong_bao_moi_tra_location_cua_dung_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "marketing.email").await["id"].as_str().unwrap().to_owned();
        let notice = json!({"text": "Now also by SMS.", "data_kinds": ["email", "phone"]});
        let answer = app
            .request(Method::POST, &format!("/api/v1/privacy/purposes/{id}/notices"))
            .token("dpo")
            .json(notice)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED);
        let location = answer.header("location").to_owned();
        assert_eq!(location, format!("/api/v1/privacy/purposes/{id}/notices/2"));

        let uri = location.trim_start_matches("/api/v1/privacy");
        let (status, got) = rest(&app, "GET", uri, "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(
            (got["data"]["version"].as_i64(), got["data"]["text"].as_str()),
            (Some(2), Some("Now also by SMS."))
        );
        let (status, got) =
            rest(&app, "GET", &format!("/purposes/{id}/notices/9"), "ada", None).await;
        assert_eq!(
            (status, got["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("privacy.notice_not_found"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_yeu_cau_qua_link_tra_location_nguoi_gui_doc_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "email", "value": "walk.in@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let id = found["data"]["id"].as_str().unwrap().to_owned();
        let (_, token) =
            rest(&app, "GET", &format!("/subjects/{id}/request-token"), "dpo", None).await;
        let token = token["data"]["token"].as_str().unwrap().to_owned();
        let answer = app
            .request(Method::POST, "/api/v1/privacy/subject-requests")
            .json(json!({"token": token, "kind": "access"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED);
        let location = answer.header("location").to_owned();
        assert_eq!(location, "/api/v1/privacy/subject-requests/status");
        // Cùng token, không đăng nhập: thấy yêu cầu vừa gửi.
        let status = app
            .request(Method::POST, &location)
            .json(json!({"token": token}))
            .send()
            .await
            .unwrap();
        assert_eq!(status.status_code(), StatusCode::OK);
        assert_eq!(status.json()["data"][0]["kind"], "access");
    })
    .await
    .unwrap();
}
