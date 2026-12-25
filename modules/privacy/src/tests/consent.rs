//! Mục đích, thông báo theo phiên bản, đồng ý / rút đồng ý.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::json;
use uuid::Uuid;

use super::{ADA, BOB, app, events, purpose, rest};
use crate::api::Consents;

#[tokio::test]
async fn dong_y_rut_dong_y_va_phien_ban_thong_bao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "marketing.email").await;
        let id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["notice"]["version"], 1);
        assert_eq!(created["notice"]["data_kinds"], json!(["email"]));

        // Khoá trùng: 409.
        let body = json!({"key": "marketing.email", "name": "x", "notice": "y"});
        let (status, problem) = rest(&app, "POST", "/purposes", "dpo", Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.purpose_key_taken"))
        );

        // Ai đăng nhập cũng đọc được mục đích.
        let (status, listed) = rest(&app, "GET", "/purposes", "ada", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["data"][0]["key"], "marketing.email");
        let (status, got) = rest(&app, "GET", &format!("/purposes/{id}"), "ada", None).await;
        assert_eq!((status, got["data"]["id"].as_str()), (StatusCode::OK, Some(id.as_str())));

        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        // Im lặng không phải đồng ý.
        assert!(!consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());
        let unknown = consents.has_consent(&tenant, ada, "nope").await.unwrap_err();
        assert_eq!(unknown.code(), "privacy.purpose_not_found");

        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        let (status, state) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(grant.clone())).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["data"]["granted"], true);
        assert!(consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());

        // Chính chủ không được kèm bằng chứng hay dùng kênh của nhân sự.
        let wrong =
            json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "x"});
        let (status, problem) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"].as_array().unwrap().len(), 2, "{problem}");

        // Phiên bản mới: đồng ý theo bản cũ bị từ chối; rút đồng ý luôn được.
        let notice = json!({"text": "Now also by SMS.", "data_kinds": ["email", "phone"]});
        let (status, published) =
            rest(&app, "POST", &format!("/purposes/{id}/notices"), "dpo", Some(notice)).await;
        assert_eq!(status, StatusCode::CREATED, "{published}");
        assert_eq!(published["data"]["notice"]["version"], 2);
        let (status, problem) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(grant)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.notice_outdated"))
        );
        let withdraw = json!({"granted": false, "notice_version": 1});
        let (status, state) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(withdraw)).await;
        assert_eq!((status, state["data"]["granted"].as_bool()), (StatusCode::OK, Some(false)));
        assert_eq!(state["data"]["channel"], "api");
        assert!(!consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());

        let (_, notices) = rest(&app, "GET", &format!("/purposes/{id}/notices"), "ada", None).await;
        assert_eq!(notices["data"].as_array().unwrap().len(), 2);
        let (_, mine) = rest(&app, "GET", "/me/consents", "ada", None).await;
        assert_eq!(mine["data"].as_array().unwrap().len(), 1);
        assert_eq!(mine["data"][0]["granted"], false);
        let (_, history) = rest(&app, "GET", "/me/consents/history", "ada", None).await;
        let history = history["data"].as_array().unwrap().clone();
        assert_eq!(history.len(), 2);
        // Mới trước: rút đồng ý, rồi đồng ý theo phiên bản 1.
        assert_eq!(
            (history[0]["granted"].as_bool(), history[1]["notice_version"].as_i64()),
            (Some(false), Some(1))
        );

        // Tắt mục đích: không nhận đồng ý mới.
        let (status, _) =
            rest(&app, "PATCH", &format!("/purposes/{id}"), "dpo", Some(json!({"active": false})))
                .await;
        assert_eq!(status, StatusCode::OK);
        let grant = json!({"granted": true, "notice_version": 2});
        let (status, problem) =
            rest(&app, "PUT", &format!("/me/consents/{id}"), "ada", Some(grant)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.purpose_inactive"))
        );

        assert_eq!(
            events(app.database()).await,
            [
                "privacy.purpose_created",
                "privacy.consent_recorded",
                "privacy.purpose_updated",
                "privacy.consent_recorded",
                "privacy.purpose_updated",
            ]
        );
    })
    .await
    .unwrap();
}

/// Nhân sự ghi thay và xem sổ của người khác; người thường và người chỉ có quyền ở một nhánh thì không.
#[tokio::test]
async fn nhan_su_ghi_thay_va_quyen_o_nut_goc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "research").await["id"].as_str().unwrap().to_owned();
        let bob = Uuid::from_u128(BOB);

        let body = json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "Form 12/2026"});
        let uri = format!("/users/{bob}/consents/{id}");
        let (status, state) = rest(&app, "PUT", &uri, "dpo", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        // Kênh của nhân sự là bắt buộc.
        let (status, _) =
            rest(&app, "PUT", &uri, "dpo", Some(json!({"granted": true, "notice_version": 1}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (_, states) = rest(&app, "GET", &format!("/users/{bob}/consents"), "dpo", None).await;
        assert_eq!(states["data"][0]["channel"], "paper");
        let (_, history) =
            rest(&app, "GET", &format!("/users/{bob}/consents/history"), "dpo", None).await;
        assert_eq!(history["data"][0]["evidence"], "Form 12/2026");
        assert_eq!(history["data"][0]["recorded_by"], Uuid::from_u128(super::DPO).to_string());
        // Chính người đó: có bằng chứng, không biết nhân sự nào ghi.
        let (_, own) = rest(&app, "GET", "/me/consents/history", "bob", None).await;
        assert_eq!(own["data"][0]["evidence"], "Form 12/2026", "{own}");
        assert_eq!(own["data"][0]["recorded_by"], serde_json::Value::Null, "{own}");

        // Người thường: 403; người có permission chỉ ở một nhánh: 403 `org_out_of_scope`.
        for (who, code) in [("ada", "permission_denied"), ("branch", "org_out_of_scope")] {
            let (status, problem) = rest(&app, "GET", &format!("/users/{bob}/consents"), who, None).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
            let (status, problem) = rest(&app, "PUT", &uri, who, Some(body.clone())).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
            let new = json!({"key": "x", "name": "x", "notice": "x"});
            let (status, problem) = rest(&app, "POST", "/purposes", who, Some(new)).await;
            assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some(code)), "{who}");
        }
        // Chính chủ chỉ thấy của mình.
        let (_, mine) = rest(&app, "GET", "/me/consents", "ada", None).await;
        assert_eq!(mine["data"], json!([]));
    })
    .await
    .unwrap();
}

/// Bảng thời hạn đọc được qua API.
#[tokio::test]
async fn bang_thoi_han_luat_dinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, rules) = rest(&app, "GET", "/rules", "ada", None).await;
        assert_eq!(status, StatusCode::OK, "{rules}");
        // Mới nhất trước: bản theo Nghị định 392/2026 (hiệu lực 15/11/2026), rồi bản gốc.
        assert_eq!(rules["data"][0]["effective_from"], "2026-11-15");
        assert_eq!(rules["data"][1]["effective_from"], "2026-01-01");
        assert_eq!(rules["data"][0]["dossiers"]["processing_impact"]["submit_within_days"], 60);
        assert_eq!(rules["data"][0]["requests"]["delete"]["complete_days"], 20);
        assert_eq!(rules["data"][0]["breach"]["authority_hours"], 72);
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service với REST.
#[tokio::test]
async fn tool_mcp_dong_y() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let ada = app.mcp("ada").await.unwrap();
        let listed = ada.call_tool(tool("privacy.list_purposes", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["key"], "newsletter");
        assert!(listed["pagination"].is_object());
        // MCP chỉ ghi lần từ chối / rút; đồng ý đi qua REST (`agent_consent.rs`).
        let set = json!({"purpose_id": id, "granted": false, "notice_version": 1});
        let state = ada.call_tool(tool("privacy.set_my_consent", set)).await.unwrap();
        assert_eq!(state.structured_content.unwrap()["data"]["granted"], false);
        let mine = ada.call_tool(tool("privacy.list_my_consents", json!({}))).await.unwrap();
        assert_eq!(mine.structured_content.unwrap()["data"][0]["channel"], "api");
        // Cùng lỗi như REST.
        let unknown = json!({"purpose_id": Uuid::now_v7(), "granted": false, "notice_version": 1});
        let unknown = ada.call_tool(tool("privacy.set_my_consent", unknown)).await.unwrap();
        assert_eq!(unknown.structured_content.unwrap()["code"], "privacy.purpose_not_found");
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhiều lần đồng ý / rút cùng lúc của một người: trạng thái hiện tại luôn khớp dòng mới nhất của sổ — trên cả hai
/// database.
#[tokio::test]
async fn ghi_dong_y_dong_thoi_trang_thai_khop_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = purpose(&app, "analytics").await["id"].as_str().unwrap().to_owned();
        let uri = format!("/me/consents/{id}");
        let calls = (0..8).map(|turn| {
            let body = json!({"granted": turn % 2 == 0, "notice_version": 1});
            rest(&app, "PUT", &uri, "ada", Some(body))
        });
        let answers = super::requests::futures_join(calls).await;
        assert!(answers.iter().all(|(status, _)| *status == StatusCode::OK), "{answers:?}");
        let (_, history) = rest(&app, "GET", "/me/consents/history?limit=1", "ada", None).await;
        let (_, states) = rest(&app, "GET", "/me/consents", "ada", None).await;
        assert_eq!(states["data"].as_array().unwrap().len(), 1);
        assert_eq!(states["data"][0]["granted"], history["data"][0]["granted"]);
        let (_, all) = rest(&app, "GET", "/me/consents/history", "ada", None).await;
        assert_eq!(all["data"].as_array().unwrap().len(), 8);
    })
    .await
    .unwrap();
}

/// Đổi khoá mục đích (gỡ trùng khoá trước khi gộp khách): khoá trùng bị từ chối, module khác hỏi theo khoá mới.
#[tokio::test]
async fn doi_khoa_muc_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let first = purpose(&app, "offers").await["id"].as_str().unwrap().to_owned();
        purpose(&app, "offers.north").await;
        let uri = format!("/purposes/{first}");
        // Mục đích đang bật: không đổi khoá.
        let (status, problem) =
            rest(&app, "PATCH", &uri, "dpo", Some(json!({"key": "offers.south"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.purpose_active"))
        );
        let off = json!({"key": "offers.north", "active": false});
        let (status, problem) = rest(&app, "PATCH", &uri, "dpo", Some(off)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.purpose_key_taken"))
        );
        let off = json!({"key": "offers.south", "active": false});
        let (status, renamed) = rest(&app, "PATCH", &uri, "dpo", Some(off)).await;
        assert_eq!(
            (status, renamed["data"]["key"].as_str()),
            (StatusCode::OK, Some("offers.south"))
        );
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        assert!(!consents.has_consent(&tenant, ada, "offers.south").await.unwrap());
        assert!(consents.has_consent(&tenant, ada, "offers").await.is_err());
    })
    .await
    .unwrap();
}
