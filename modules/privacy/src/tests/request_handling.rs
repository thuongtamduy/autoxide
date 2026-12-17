//! Xử lý yêu cầu của chủ thể: rút đồng ý không nêu mục đích, bộ lọc cho nhân sự, báo chủ thể khi gia hạn / đóng —
//! trên database gate đang chọn.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::{ADA, app, purpose, rest};
use crate::api::Consents;

/// Yêu cầu rút đồng ý không nêu mục đích: đóng `completed` thì mọi đồng ý còn giữ thành `false`, người khác không bị
/// đụng.
#[tokio::test]
async fn rut_dong_y_khong_neu_muc_dich_rut_moi_dong_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let grant = json!({"granted": true, "notice_version": 1});
        for key in ["marketing.email", "marketing.sms"] {
            let id = purpose(&app, key).await["id"].as_str().unwrap().to_owned();
            for who in ["ada", "bob"] {
                let (status, _) =
                    rest(&app, "PUT", &format!("/me/consents/{id}"), who, Some(grant.clone()))
                        .await;
                assert_eq!(status, StatusCode::OK);
            }
        }
        let (status, created) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "withdraw_consent"})))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let close = json!({"outcome": "completed", "resolution": "Every consent withdrawn."});
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");

        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let (ada, bob) = (Uuid::from_u128(ADA), Uuid::from_u128(super::BOB));
        for key in ["marketing.email", "marketing.sms"] {
            assert!(!consents.has_consent(&tenant, ada, key).await.unwrap(), "{key}");
            assert!(consents.has_consent(&tenant, bob, key).await.unwrap(), "{key}");
        }
        let (_, history) = rest(&app, "GET", "/me/consents/history", "ada", None).await;
        let withdrawn = history["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["granted"] == false && entry["channel"] == "request")
            .count();
        assert_eq!(withdrawn, 2, "{history}");
    })
    .await
    .unwrap();
}

/// Nhân sự lọc theo loại, người xử lý, hạn (quá hạn / sắp quá hạn — chỉ yêu cầu còn mở) và sắp theo hạn.
#[tokio::test]
async fn loc_va_sap_danh_sach_yeu_cau_theo_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = Uuid::from_u128(ADA);
        let now = Timestamp::now();
        // Nhận lùi ngày: `access` 20 ngày trước đã quá hạn; `object` 10 ngày trước còn hạn; `delete` nhận hôm nay.
        let mut ids = Vec::new();
        for (kind, days) in [("access", 20), ("object", 10), ("delete", 0)] {
            let body = json!({
                "user_id": ada, "kind": kind, "channel": "paper",
                "received_at": now - Duration::from_days(days),
            });
            let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            ids.push(created["data"]["id"].as_str().unwrap().to_owned());
        }
        let dpo = Uuid::from_u128(super::DPO);
        let (status, _) = rest(
            &app,
            "PATCH",
            &format!("/requests/{}", ids[1]),
            "dpo",
            Some(json!({"assignee_id": dpo})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let listed = async |query: &str| {
            let (status, page) =
                rest(&app, "GET", &format!("/requests?{query}"), "dpo", None).await;
            assert_eq!(status, StatusCode::OK, "{query}: {page}");
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let encoded = |at: Timestamp| at.to_rfc3339().replace('+', "%2B");
        // Mặc định: mới nhận trước (ID là UUIDv7, theo lúc ghi).
        assert_eq!(listed("").await, vec![ids[2].clone(), ids[1].clone(), ids[0].clone()]);
        // Theo hạn: gần nhất trước.
        assert_eq!(listed("sort=due").await, vec![ids[0].clone(), ids[1].clone(), ids[2].clone()]);
        assert_eq!(
            listed("sort=due&order=desc").await,
            vec![ids[2].clone(), ids[1].clone(), ids[0].clone()]
        );
        assert_eq!(listed("kind=object").await, vec![ids[1].clone()]);
        assert_eq!(listed(&format!("assignee_id={dpo}")).await, vec![ids[1].clone()]);
        assert_eq!(
            listed(&format!("due_before={}&sort=due", encoded(now))).await,
            vec![ids[0].clone()]
        );
        let soon = encoded(now + Duration::from_days(10));
        assert_eq!(
            listed(&format!("due_before={soon}&sort=due")).await,
            vec![ids[0].clone(), ids[1].clone()]
        );
        assert_eq!(
            listed(&format!("user_id={ada}&status=received&sort=due&limit=1")).await,
            vec![ids[0].clone()]
        );

        // Đóng thì không còn là quá hạn.
        let close = json!({"outcome": "completed", "resolution": "Sent."});
        rest(&app, "POST", &format!("/requests/{}/close", ids[0]), "dpo", Some(close)).await;
        assert!(listed(&format!("due_before={}", encoded(now))).await.is_empty());

        // Giá trị sai: mọi lỗi báo một lần.
        let (status, problem) =
            rest(&app, "GET", "/requests?kind=x&sort=y&status=z&limit=0", "dpo", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let mut fields: Vec<_> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap().to_owned())
            .collect();
        fields.sort();
        assert_eq!(fields, ["kind", "limit", "sort", "status"], "{problem}");

        // Tool MCP cùng tham số.
        let client = app.mcp("dpo").await.unwrap();
        let got = client
            .call_tool(autoxide_testkit::tool(
                "privacy.list_requests",
                json!({"sort": "due", "kind": "object"}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(got["data"][0]["id"].as_str(), Some(ids[1].as_str()), "{got}");
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Gia hạn và đóng yêu cầu ghi event `privacy.request_outcome` (để module gửi tin báo chủ thể), không mang chữ tự do;
/// người không tài khoản thấy lý do gia hạn / kết quả trên trang trạng thái theo token.
#[tokio::test]
async fn bao_chu_the_khi_gia_han_va_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, own) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        let id = own["data"]["id"].as_str().unwrap().to_owned();
        let extend = json!({"days": 5, "reason": "We need data from our processor."});
        let (status, _) = rest(&app, "POST", &format!("/requests/{id}/extend"), "dpo", Some(extend)).await;
        assert_eq!(status, StatusCode::OK);
        // Đổi người xử lý không phải điều cần báo.
        let (status, _) = rest(&app, "PATCH", &format!("/requests/{id}"), "dpo", Some(json!({"responded": true}))).await;
        assert_eq!(status, StatusCode::OK);
        let close = json!({"outcome": "rejected", "resolution": "The law requires us to keep these records."});
        let (status, _) = rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK);

        let sql = "SELECT payload FROM privacy_events WHERE name = 'privacy.request_outcome' ORDER BY id";
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let payloads: Vec<serde_json::Value> = rows.iter().map(|(text,)| serde_json::from_str(text).unwrap()).collect();
        assert_eq!(payloads.len(), 2, "{payloads:?}");
        let ada = Uuid::from_u128(ADA).to_string();
        assert_eq!(
            (payloads[0]["outcome"].as_str(), payloads[0]["user_id"].as_str(), payloads[0]["closed_at"].is_null()),
            (Some("extended"), Some(ada.as_str()), true)
        );
        assert_eq!((payloads[1]["outcome"].as_str(), payloads[1]["request_id"].as_str()), (Some("rejected"), Some(id.as_str())));
        let text = rows.iter().map(|(text,)| text.as_str()).collect::<String>();
        assert!(!text.contains("processor") && !text.contains("keep these records"), "không chữ tự do: {text}");

        // Người không có tài khoản: `user_id` rỗng; trang trạng thái trả lý do gia hạn và kết quả.
        let body = json!({"kind": "email", "value": "walk.in@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let subject = found["data"]["id"].as_str().unwrap().to_owned();
        let (_, token) = rest(&app, "GET", &format!("/subjects/{subject}/request-token"), "dpo", None).await;
        let token = token["data"]["token"].as_str().unwrap().to_owned();
        let answer = app
            .request(autoxide_testkit::http::Method::POST, "/api/v1/privacy/subject-requests")
            .json(json!({"token": token, "kind": "delete"}))
            .send()
            .await
            .unwrap();
        let request = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        let extend = json!({"days": 3, "reason": "Our backup provider must act too."});
        rest(&app, "POST", &format!("/requests/{request}/extend"), "dpo", Some(extend)).await;
        let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let last: serde_json::Value = serde_json::from_str(&rows.last().unwrap().0).unwrap();
        assert_eq!((last["user_id"].clone(), last["subject_id"].as_str()), (serde_json::Value::Null, Some(subject.as_str())));
        let status = app
            .request(autoxide_testkit::http::Method::POST, "/api/v1/privacy/subject-requests/status")
            .json(json!({"token": token}))
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(
            (status["data"][0]["extension_days"].as_i64(), status["data"][0]["extension_reason"].as_str()),
            (Some(3), Some("Our backup provider must act too."))
        );
        assert!(status["data"][0].get("details").is_none());
    })
    .await
    .unwrap();
}

/// Rút đồng ý không nêu mục đích chỉ rút đồng ý có TRƯỚC lúc ghi yêu cầu: đồng ý đưa ra sau đó (ý chí mới hơn) giữ.
#[tokio::test]
async fn rut_moi_dong_y_khong_cuon_dong_y_dua_ra_sau_yeu_cau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let grant = json!({"granted": true, "notice_version": 1});
        let old = purpose(&app, "marketing.email").await["id"].as_str().unwrap().to_owned();
        rest(&app, "PUT", &format!("/me/consents/{old}"), "ada", Some(grant.clone())).await;
        let (_, created) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "withdraw_consent"})))
                .await;
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let later = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        rest(&app, "PUT", &format!("/me/consents/{later}"), "ada", Some(grant)).await;
        let close = json!({"outcome": "completed", "resolution": "Withdrawn."});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        assert!(!consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());
        assert!(
            consents.has_consent(&tenant, ada, "newsletter").await.unwrap(),
            "đồng ý sau yêu cầu được giữ"
        );
    })
    .await
    .unwrap();
}
