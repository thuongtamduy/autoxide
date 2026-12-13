//! Gỡ hạn chế / phản đối đã hoàn tất (REST và tool MCP cùng service), và vô hiệu đồng ý ghi trước khi tài khoản bị
//! khoá vì người lạ có thể đã giữ nó (`auth.access_revoked` lý do `locked_out`). Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::event::{Delivered, EventHandler as _, Outbox};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, DPO, app, events, purpose, rest};
use crate::api::Consents;

async fn grant(app: &TestApp, purpose_id: &str) {
    let body = json!({"granted": true, "notice_version": 1});
    let (status, answer) =
        rest(app, "PUT", &format!("/me/consents/{purpose_id}"), "ada", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn submit(app: &TestApp, body: Value) -> String {
    let (status, created) = rest(app, "POST", "/me/requests", "ada", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn lift(app: &TestApp, who: &str, id: &str, reason: &str) -> (StatusCode, Value) {
    rest(app, "POST", &format!("/requests/{id}/lift"), who, Some(json!({"reason": reason}))).await
}

fn resumed(names: &[String]) -> usize {
    names.iter().filter(|name| *name == "privacy.processing_resumed").count()
}

/// REST: chỉ gỡ được yêu cầu hạn chế / phản đối đã `completed`, cần `privacy.requests.manage`; gỡ thì đồng ý tính lại,
/// ghi ai / lúc nào / vì sao, có event; gọi lại không ghi thêm.
#[tokio::test]
async fn go_han_che_da_hoan_tat_qua_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        grant(&app, &newsletter).await;
        let consents = app.api::<dyn Consents>().unwrap();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let id = submit(&app, json!({"kind": "object", "purpose_id": newsletter})).await;

        // Còn mở: chưa gỡ được (đóng `rejected` mới là đường của yêu cầu còn mở).
        let (status, open) = lift(&app, "dpo", &id, "Withdrawn.").await;
        assert_eq!(status, StatusCode::CONFLICT, "{open}");
        assert_eq!(open["code"], "privacy.request_not_completed");
        let body = json!({"outcome": "completed", "resolution": "Stopped."});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());

        let (status, _) = lift(&app, "ada", &id, "Withdrawn.").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, empty) = lift(&app, "dpo", &id, "  ").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{empty}");
        let access = submit(&app, json!({"kind": "access"})).await;
        let (status, wrong) = lift(&app, "dpo", &access, "No.").await;
        assert_eq!(status, StatusCode::CONFLICT, "{wrong}");
        assert_eq!(wrong["code"], "privacy.request_not_restricting");
        let (status, missing) = lift(&app, "dpo", &Uuid::now_v7().to_string(), "No.").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");

        let (status, lifted) = lift(&app, "dpo", &id, "The subject withdrew the objection.").await;
        assert_eq!(status, StatusCode::OK, "{lifted}");
        assert_eq!(lifted["data"]["status"], "lifted");
        assert_eq!(lifted["data"]["lifted_by"], Uuid::from_u128(DPO).to_string());
        assert_eq!(lifted["data"]["lift_reason"], "The subject withdrew the objection.");
        assert!(lifted["data"]["lifted_at"].is_string());
        assert!(!consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert_eq!(resumed(&events(app.database()).await), 1);

        // Gọi lại: trả nguyên yêu cầu, không event mới.
        let (status, again) = lift(&app, "dpo", &id, "Again.").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["data"]["lift_reason"], "The subject withdrew the objection.");
        assert_eq!(resumed(&events(app.database()).await), 1);
        let (_, listed) = rest(&app, "GET", "/requests?status=lifted", "dpo", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1, "{listed}");
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service: gỡ được với `privacy.requests.manage`, người không có quyền thì không.
#[tokio::test]
async fn go_han_che_qua_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = submit(&app, json!({"kind": "restrict"})).await;
        let body = json!({"outcome": "completed", "resolution": "Restricted."});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK);

        let ada = app.mcp("ada").await.unwrap();
        let denied = ada
            .call_tool(tool("privacy.lift_privacy_restriction", json!({"id": id, "reason": "x"})))
            .await;
        assert!(denied.is_err() || denied.unwrap().is_error == Some(true));
        ada.cancel().await.unwrap();

        let dpo = app.mcp("dpo").await.unwrap();
        let input = json!({"id": id, "reason": "The legal basis ended."});
        let result = dpo.call_tool(tool("privacy.lift_privacy_restriction", input)).await.unwrap();
        let body = result.structured_content.unwrap();
        assert_eq!(body["data"]["status"], "lifted", "{body}");
        assert_eq!(body["data"]["lift_reason"], "The legal basis ended.");
        dpo.cancel().await.unwrap();
        assert_eq!(resumed(&events(app.database()).await), 1);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        assert!(purpose(&app, "offers").await["id"].is_string());
        assert!(!consents.is_restricted(&tenant, Uuid::from_u128(ADA), "offers").await.unwrap());
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá vì người lạ có thể đã giữ (`locked_out`): mọi đồng ý ghi trước lúc đó bị vô hiệu — sổ thêm dòng
/// `voided`, không mất dòng nào, có event; lý do khác không đổi gì; đồng ý lại sau đó giữ nguyên dù event tới lại.
#[tokio::test]
async fn khoa_tai_khoan_vo_hieu_dong_y_ghi_truoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let sms = purpose(&app, "marketing.sms").await["id"].as_str().unwrap().to_owned();
        grant(&app, &newsletter).await;
        grant(&app, &sms).await;
        let consents = app.api::<dyn Consents>().unwrap();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let service = Arc::new(crate::service::PrivacyService::new(
            Outbox::standalone("privacy", crate::events::all()),
            crate::rules::Rules::vietnam().unwrap(),
            crate::service::KernelParts {
                export: app.modules().personal_data(),
                processors: Default::default(),
                retention: Default::default(),
            },
        ));
        let listener = crate::takeover::AccessRevokedListener(service);
        let revoked = |reason: &str, at: Timestamp| {
            let mut event = Delivered::new(
                tenant.clone(),
                "auth",
                autoxide_kernel::unstable::accounts::ACCESS_REVOKED.to_owned(),
                json!({"after": {"user_id": ada, "reason": reason}}),
            );
            event.occurred_at = at;
            event
        };
        let history = async || {
            let (_, page) = rest(&app, "GET", "/me/consents/history?limit=100", "ada", None).await;
            page["data"].as_array().unwrap().clone()
        };

        listener.handle(&revoked("disabled", Timestamp::now())).await.unwrap();
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());

        let locked = revoked("locked_out", Timestamp::now());
        listener.handle(&locked).await.unwrap();
        listener.handle(&locked).await.unwrap();
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.has_consent(&tenant, ada, "marketing.sms").await.unwrap());
        let rows = history().await;
        assert_eq!(rows.len(), 4, "{rows:?}");
        let voided: Vec<&Value> = rows.iter().filter(|row| row["channel"] == "voided").collect();
        assert_eq!(voided.len(), 2, "{rows:?}");
        assert!(voided.iter().all(|row| row["granted"] == false));
        let recorded = events(app.database()).await;
        assert_eq!(recorded.iter().filter(|name| *name == "privacy.consent_recorded").count(), 4);

        // Chủ thể đồng ý lại sau khi nhận tài khoản; event cũ tới lại không đè.
        grant(&app, &newsletter).await;
        listener
            .handle(&revoked("locked_out", Timestamp::now() - Duration::from_hours(1)))
            .await
            .unwrap();
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert_eq!(history().await.len(), 5);
    })
    .await
    .unwrap();
}
