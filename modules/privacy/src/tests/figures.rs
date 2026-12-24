//! Số liệu tổng quan của module: yêu cầu và sự cố chưa đóng. Có đủ permission nhưng chỉ ở một chi nhánh thì không thấy,
//! như danh sách.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::breaches::breach;
use super::{app, rest};

/// Các con số của module mà `who` thấy, theo id.
async fn figures(app: &TestApp, who: &str) -> Vec<(String, i64)> {
    let body = app.get("/api/v1/kernel/figures").token(who).send().await.unwrap().json();
    let all = body["data"].as_array().unwrap_or_else(|| panic!("{body}")).iter();
    all.filter(|figure| figure["id"].as_str().unwrap().starts_with("privacy."))
        .map(|figure| {
            (figure["id"].as_str().unwrap().to_owned(), figure["count"].as_i64().unwrap())
        })
        .collect()
}

fn shown(breaches: i64, requests: i64) -> Vec<(String, i64)> {
    vec![
        ("privacy.open_breaches".to_owned(), breaches),
        ("privacy.open_requests".to_owned(), requests),
    ]
}

#[tokio::test]
async fn dem_viec_chua_dong_cho_nguoi_o_goc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = async |uri: &str, who: &str, body: Value| -> String {
            let (status, made) = rest(&app, "POST", uri, who, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            made["data"]["id"].as_str().unwrap().to_owned()
        };
        assert_eq!(figures(&app, "dpo").await, shown(0, 0));
        let first = created("/breaches", "dpo", breach(false)).await;
        created("/breaches", "dpo", breach(false)).await;
        let request = created("/me/requests", "ada", json!({"kind": "access"})).await;
        // Đã khống chế vẫn chưa đóng.
        let contained = Some(json!({"status": "contained"}));
        let (status, _) =
            rest(&app, "PATCH", &format!("/breaches/{first}"), "dpo", contained).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(figures(&app, "dpo").await, shown(2, 1));
        for who in ["branch", "clerk", "ada"] {
            assert!(figures(&app, who).await.is_empty(), "{who}");
        }
        let close = Some(json!({"outcome": "completed", "resolution": "Sent."}));
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", close).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        assert_eq!(figures(&app, "dpo").await, shown(2, 0));
    })
    .await
    .unwrap();
}
