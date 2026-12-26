//! Hạn chế / phản đối xử lý có tác dụng: từ lúc nhận yêu cầu, `has_consent` trả `false` và `is_restricted` trả `true`
//! cho mục đích đó (không nêu mục đích: mọi mục đích); từ chối thì gỡ; đóng `completed` thì giữ tới khi người đó đồng
//! ý lại; so "trước / sau" bằng lúc GHI yêu cầu, không bằng `received_at` lùi về quá khứ. Gỡ hạn chế có event. Yêu
//! cầu xoá đóng kèm bằng chứng. Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestApp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, DPO, app, events, purpose, rest};
use crate::api::Consents;

async fn grant(app: &autoxide_testkit::TestApp, who: &str, purpose_id: &str) {
    let body = json!({"granted": true, "notice_version": 1});
    let (status, answer) =
        rest(app, "PUT", &format!("/me/consents/{purpose_id}"), who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn submit(app: &autoxide_testkit::TestApp, body: Value) -> String {
    let (status, created) = rest(app, "POST", "/me/requests", "ada", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn close(app: &autoxide_testkit::TestApp, id: &str, outcome: &str) {
    let mut body = json!({"outcome": outcome, "resolution": "Handled."});
    // Từ chối phản đối / hạn chế phải nêu căn cứ luật.
    if outcome == "rejected" {
        body["refusal_basis"] = json!("legal_obligation");
    }
    let (status, answer) =
        rest(app, "POST", &format!("/requests/{id}/close"), "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// Phản đối một mục đích: chặn ngay mục đích đó (không chặn mục đích khác), REST `effective` khớp, có event; từ chối
/// yêu cầu thì đồng ý tính lại.
#[tokio::test]
async fn phan_doi_mot_muc_dich_chan_ngay_tu_choi_thi_go() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let sms = purpose(&app, "marketing.sms").await["id"].as_str().unwrap().to_owned();
        grant(&app, "ada", &newsletter).await;
        grant(&app, "ada", &sms).await;
        let consents = app.api::<dyn Consents>().unwrap();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());

        let id = submit(&app, json!({"kind": "object", "purpose_id": newsletter})).await;
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());
        assert!(consents.has_consent(&tenant, ada, "marketing.sms").await.unwrap());
        assert!(!consents.is_restricted(&tenant, ada, "marketing.sms").await.unwrap());
        let (_, states) = rest(&app, "GET", "/me/consents", "ada", None).await;
        for state in states["data"].as_array().unwrap() {
            let restricted = state["purpose_id"] == newsletter.as_str();
            assert_eq!(state["effective"], !restricted, "{state}");
        }
        let names = events(app.database()).await;
        assert_eq!(names.iter().filter(|name| *name == "privacy.processing_restricted").count(), 1);
        let unknown = consents.is_restricted(&tenant, ada, "no.such").await.unwrap_err();
        assert_eq!(unknown.code(), "privacy.purpose_not_found");

        close(&app, &id, "rejected").await;
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());
        let names = events(app.database()).await;
        assert_eq!(names.iter().filter(|name| *name == "privacy.processing_resumed").count(), 1);
    })
    .await
    .unwrap();
}

/// Ada đồng ý lúc này; nhân sự ghi SAU đó một lời phản đối nhận bằng thư từ hôm qua (`received_at` lùi về trước lần
/// đồng ý). Yêu cầu ghi sau lần đồng ý nên có hiệu lực: event báo dừng và `has_consent` trả `false` khớp nhau.
#[tokio::test]
async fn phan_doi_ghi_lui_ngay_nhan_van_co_hieu_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        grant(&app, "ada", &newsletter).await;
        let consents = app.api::<dyn Consents>().unwrap();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());

        let yesterday = Timestamp::now() - Duration::from_days(1);
        let body = json!({
            "user_id": ada, "kind": "object", "purpose_id": newsletter,
            "channel": "paper", "received_at": yesterday,
        });
        let (status, created) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let names = events(app.database()).await;
        assert_eq!(names.iter().filter(|name| *name == "privacy.processing_restricted").count(), 1);
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());
        // Đồng ý lại SAU khi yêu cầu được ghi: ý chí mới nhất thắng.
        grant(&app, "ada", &newsletter).await;
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
    })
    .await
    .unwrap();
}

/// Hạn chế không nêu mục đích: chặn mọi mục đích, đóng `completed` vẫn chặn; đồng ý lại một mục đích sau đó chỉ gỡ
/// cho mục đích ấy. Rút đồng ý sau yêu cầu không gỡ gì. Người khác không bị đụng.
#[tokio::test]
async fn han_che_moi_muc_dich_dong_y_lai_go_tung_muc_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let sms = purpose(&app, "marketing.sms").await["id"].as_str().unwrap().to_owned();
        for who in ["ada", "bob"] {
            grant(&app, who, &newsletter).await;
            grant(&app, who, &sms).await;
        }
        let consents = app.api::<dyn Consents>().unwrap();
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let bob = Uuid::from_u128(super::BOB);

        let id = submit(&app, json!({"kind": "restrict", "details": "Pause everything."})).await;
        close(&app, &id, "completed").await;
        for key in ["newsletter", "marketing.sms"] {
            assert!(!consents.has_consent(&tenant, ada, key).await.unwrap(), "{key}");
            assert!(consents.is_restricted(&tenant, ada, key).await.unwrap(), "{key}");
            assert!(consents.has_consent(&tenant, bob, key).await.unwrap(), "{key}");
        }
        // Rút đồng ý không phải ý muốn được xử lý: vẫn bị hạn chế.
        let withdraw = json!({"granted": false, "notice_version": 1});
        rest(&app, "PUT", &format!("/me/consents/{sms}"), "ada", Some(withdraw)).await;
        assert!(consents.is_restricted(&tenant, ada, "marketing.sms").await.unwrap());

        grant(&app, "ada", &newsletter).await;
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        assert!(!consents.is_restricted(&tenant, ada, "newsletter").await.unwrap());
        assert!(consents.is_restricted(&tenant, ada, "marketing.sms").await.unwrap());
    })
    .await
    .unwrap();
}

/// Yêu cầu xoá đóng tay `completed`: ghi người xác nhận và phần dữ liệu còn lại; đóng do xoá tài khoản: ghi ID event
/// xoá. Bằng chứng có trong bản xuất của chủ thể và trong event.
#[tokio::test]
async fn yeu_cau_xoa_dong_kem_bang_chung() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", ADA, &[])
            .user("dpo", DPO, &super::ALL)
            .module(crate::module())
            .module(Leftover)
            .build()
            .await
            .unwrap();
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        grant(&app, "ada", &newsletter).await;
        let manual =
            submit(&app, json!({"kind": "delete", "details": "Delete my phone number."})).await;
        close(&app, &manual, "completed").await;

        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        let exported = crate::requests::export(&tenant, &[ada]).await.unwrap();
        let confirmed = &exported[0]["evidence"]["confirmed"];
        assert_eq!(confirmed.get("by"), None, "bản cho chủ thể không nêu nhân sự");
        assert!(confirmed["checked_at"].is_string());
        // Module `leftover` còn hai mục; phần của `privacy` không tính (sổ đồng ý là bằng chứng phải giữ).
        assert_eq!(confirmed["remaining"], json!({"leftover": 2}));
        // Đọc được qua REST và MCP (cùng kiểu trả lời).
        let (status, rest_view) =
            rest(&app, "GET", &format!("/requests/{manual}"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK, "{rest_view}");
        assert_eq!(rest_view["data"]["evidence"]["confirmed"]["remaining"], json!({"leftover": 2}));
        let dpo = app.mcp("dpo").await.unwrap();
        let got = dpo
            .call_tool(autoxide_testkit::tool("privacy.get_privacy_request", json!({"id": manual})))
            .await
            .unwrap();
        let got = got.structured_content.unwrap();
        assert_eq!(got["data"]["evidence"], rest_view["data"]["evidence"], "{got}");
        dpo.cancel().await.unwrap();

        let pending = submit(&app, json!({"kind": "delete"})).await;
        let service = crate::service::PrivacyService::new(
            Outbox::standalone("privacy", crate::events::all()),
            crate::rules::Rules::vietnam().unwrap(),
            crate::service::KernelParts {
                accounts: None,
                export: app.modules().personal_data(),
                processors: Default::default(),
                retention: Default::default(),
                secrets: app.api::<autoxide_kernel::secret::SecretKey>().unwrap(),
                jobs: autoxide_kernel::job::JobQueue::new("privacy"),
                links: Default::default(),
            },
        );
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada}}),
        );
        service.handle(&deleted).await.unwrap();
        service.handle(&deleted).await.unwrap();
        while app.run_jobs().await.unwrap() > 0 {}
        let exported = crate::requests::export(&tenant, &[ada]).await.unwrap();
        let closed = exported.iter().find(|row| row["id"] == pending.as_str()).unwrap();
        assert_eq!(closed["status"], "completed");
        assert_eq!(closed["evidence"]["account_deleted"]["event_id"], deleted.id.to_string());
        assert_eq!(closed["evidence"]["account_deleted"]["remaining"], json!({"leftover": 2}));
        // Yêu cầu đã đóng trước đó giữ bằng chứng của nó.
        let first = exported.iter().find(|row| row["id"] == manual.as_str()).unwrap();
        assert!(first["evidence"]["confirmed"].is_object());
    })
    .await
    .unwrap();
}

/// Module giả còn giữ hai mục dữ liệu của mọi người (người dùng chỉ xin xoá một phần).
struct Leftover;

#[autoxide_kernel::async_trait]
impl PersonalData for Leftover {
    async fn export(&self, _tenant: &TenantContext, _user_id: Uuid) -> Result<Value, Error> {
        Ok(json!([{"phone": "redacted"}, {"note": "kept"}]))
    }
}

impl Module for Leftover {
    fn manifest(&self) -> Manifest {
        Manifest::new("leftover", "Test module that keeps some personal data.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn PersonalData>(Arc::new(Leftover))
    }
}
