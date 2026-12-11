//! Đồng ý chỉ tính khi còn hiệu lực: theo phiên bản thông báo chưa bị thay bởi thay đổi trọng yếu, mục đích đang bật,
//! chưa rút. `has_consent` (module khác), REST và MCP luôn trả lời như nhau.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, app, purpose, rest};
use crate::api::Consents;

/// Câu trả lời của ba đường cho `ada` với mục đích `key` (`id`): `has_consent`, REST `/me/consents`, tool MCP
/// `list_my_consents` — `(has_consent, effective REST, reconsent_required REST)`; MCP phải khớp REST.
async fn answers(app: &TestApp, key: &str, id: &str) -> (bool, bool, bool) {
    let consents = app.api::<dyn Consents>().unwrap();
    let has = consents.has_consent(&app.default_tenant(), Uuid::from_u128(ADA), key).await.unwrap();
    let (status, mine) = rest(app, "GET", "/me/consents", "ada", None).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    let item = only(&mine, id);
    let client = app.mcp("ada").await.unwrap();
    let listed = client.call_tool(tool("privacy.list_my_consents", json!({}))).await.unwrap();
    let listed = listed.structured_content.unwrap();
    client.cancel().await.unwrap();
    assert_eq!(only(&listed, id), item, "MCP và REST phải trả cùng trạng thái");
    // Nhân sự xem trạng thái của người đó: cùng câu trả lời.
    let (_, staff) =
        rest(app, "GET", &format!("/users/{}/consents", Uuid::from_u128(ADA)), "dpo", None).await;
    assert_eq!(only(&staff, id), item);
    let effective = item["effective"].as_bool().unwrap();
    assert_eq!(has, effective, "has_consent phải đúng bằng `effective`: {item}");
    (has, effective, item["reconsent_required"].as_bool().unwrap())
}

fn only(page: &Value, purpose_id: &str) -> Value {
    let items: Vec<&Value> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["purpose_id"] == purpose_id)
        .collect();
    assert_eq!(items.len(), 1, "{page}");
    items[0].clone()
}

async fn publish(app: &TestApp, id: &str, body: Value) -> (StatusCode, Value) {
    rest(app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(body)).await
}

async fn grant(app: &TestApp, id: &str, version: i64) -> Value {
    let body = json!({"granted": true, "notice_version": version});
    let (status, state) = rest(app, "PUT", &format!("/me/consents/{id}"), "ada", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    state["data"].clone()
}

#[tokio::test]
async fn dong_y_ban_cu_het_tinh_khi_thong_bao_doi_trong_yeu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "marketing.sms").await;
        let id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["consent_from_version"], 1);
        assert_eq!(created["notice"]["reconsent"], false);

        let state = grant(&app, &id, 1).await;
        assert_eq!((state["effective"].as_bool(), state["reconsent_required"].as_bool()), (Some(true), Some(false)));
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));

        // Sửa câu chữ (`reconsent: false`): đồng ý cũ vẫn tính.
        let fix = json!({"text": "We send offers to your email (typo fixed).", "data_kinds": ["email"], "reconsent": false});
        let (status, fixed) = publish(&app, &id, fix).await;
        assert_eq!(status, StatusCode::CREATED, "{fixed}");
        assert_eq!(fixed["data"]["notice"]["version"], 2);
        assert_eq!(fixed["data"]["notice"]["reconsent"], false);
        assert_eq!(fixed["data"]["consent_from_version"], 1);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));

        // Thêm loại dữ liệu, thêm dữ liệu nhạy cảm: không được đánh dấu "chỉ sửa câu chữ"; không đổi gì.
        for (body, why) in [
            (json!({"text": "Also by phone.", "data_kinds": ["email", "phone"], "reconsent": false}), "kinds"),
            (
                json!({"text": "Also health.", "data_kinds": ["email"], "sensitive": true, "reconsent": false}),
                "sensitive",
            ),
        ] {
            let (status, problem) = publish(&app, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
            assert_eq!(problem["errors"][0]["field"], "reconsent", "{problem}");
            assert!(problem["errors"][0]["detail"].as_str().unwrap().contains(why), "{problem}");
        }
        let (_, same) = rest(&app, "GET", &format!("/purposes/{id}"), "ada", None).await;
        assert_eq!(same["data"]["notice"]["version"], 2);

        // Thông báo mới mặc định đòi xin lại: đồng ý theo bản cũ thôi tính ở mọi đường.
        let (status, changed) =
            publish(&app, &id, json!({"text": "Also by phone.", "data_kinds": ["email", "phone"]})).await;
        assert_eq!(status, StatusCode::CREATED, "{changed}");
        assert_eq!(changed["data"]["notice"]["reconsent"], true);
        assert_eq!(changed["data"]["consent_from_version"], 3);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (false, false, true));
        let (_, mine) = rest(&app, "GET", "/me/consents", "ada", None).await;
        // Câu trả lời gần nhất vẫn là đồng ý (bản 1): chỉ không còn tính.
        assert_eq!((only(&mine, &id)["granted"].as_bool(), only(&mine, &id)["notice_version"].as_i64()), (Some(true), Some(1)));

        // Đồng ý lại theo bản đang dùng: tính lại.
        let state = grant(&app, &id, 3).await;
        assert_eq!(state["effective"], true);
        assert_eq!(answers(&app, "marketing.sms", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn muc_dich_tat_hay_rut_dong_y_thi_khong_tinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "profiling").await["id"].as_str().unwrap().to_owned();
        grant(&app, &id, 1).await;
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));

        // Tắt mục đích: không tính, cũng không cần hỏi lại (mục đích không nhận đồng ý mới).
        let uri = format!("/purposes/{id}");
        let (status, _) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"active": false}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answers(&app, "profiling", &id).await, (false, false, false));
        // Bật lại: đồng ý chưa rút, theo thông báo chưa bị thay — tính lại.
        let (status, _) = rest(&app, "PATCH", &uri, "dpo", Some(json!({"active": true}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));

        // Rút đồng ý (qua MCP): không tính ở mọi đường.
        let client = app.mcp("ada").await.unwrap();
        let withdraw = json!({"purpose_id": id, "granted": false, "notice_version": 1});
        let state = client.call_tool(tool("privacy.set_my_consent", withdraw)).await.unwrap();
        let state = state.structured_content.unwrap();
        client.cancel().await.unwrap();
        assert_eq!(
            (state["data"]["effective"].as_bool(), state["data"]["reconsent_required"].as_bool()),
            (Some(false), Some(false)),
            "{state}"
        );
        assert_eq!(answers(&app, "profiling", &id).await, (false, false, false));

        // Nhân sự ghi thay một đồng ý trên giấy: câu trả lời mang `effective`.
        let body =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "Form 7"});
        let uri = format!("/users/{}/consents/{id}", Uuid::from_u128(ADA));
        let (status, state) = rest(&app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(
            (status, state["data"]["effective"].as_bool()),
            (StatusCode::OK, Some(true)),
            "{state}"
        );
        assert_eq!(answers(&app, "profiling", &id).await, (true, true, false));
    })
    .await
    .unwrap();
}

/// Đồng ý theo bản 1 chạy cùng lúc với lệnh đăng bản 2 đòi xin lại: dù lệnh nào xong trước, kết cục không bao giờ là
/// "đồng ý theo bản cũ mà vẫn tính" — trên cả hai database.
#[tokio::test]
async fn dong_y_va_dang_thong_bao_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..4 {
            let key = format!("race.{round}");
            let id = purpose(&app, &key).await["id"].as_str().unwrap().to_owned();
            let shared = &app;
            let calls = [
                (
                    "PUT",
                    format!("/me/consents/{id}"),
                    "ada",
                    json!({"granted": true, "notice_version": 1}),
                ),
                (
                    "POST",
                    format!("/purposes/{id}/notices"),
                    "dpo",
                    json!({"text": "v2", "data_kinds": ["email"]}),
                ),
            ]
            .map(|(method, uri, who, body)| async move {
                rest(shared, method, &uri, who, Some(body)).await
            });
            let [consent, notice] = super::requests::futures_join(calls).await.try_into().unwrap();
            assert_eq!(notice.0, StatusCode::CREATED, "{notice:?}");
            match consent.0 {
                // Đồng ý ghi trước: bản 2 làm nó hết tính.
                StatusCode::OK => assert_eq!(answers(&app, &key, &id).await, (false, false, true)),
                // Bản 2 đăng trước: đồng ý theo bản 1 bị từ chối.
                StatusCode::CONFLICT => {
                    assert_eq!(consent.1["code"], "privacy.notice_outdated");
                    let consents = app.api::<dyn Consents>().unwrap();
                    let tenant = app.default_tenant();
                    let has = consents.has_consent(&tenant, Uuid::from_u128(ADA), &key).await;
                    assert!(!has.unwrap());
                }
                other => panic!("unexpected {other}: {consent:?}"),
            }
        }
    })
    .await
    .unwrap();
}
