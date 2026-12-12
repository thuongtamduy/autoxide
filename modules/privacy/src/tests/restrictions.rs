//! Hạn chế / phản đối xử lý có tác dụng: từ lúc nhận yêu cầu, `has_consent` trả `false` và `is_restricted` trả `true`
//! cho mục đích đó (không nêu mục đích: mọi mục đích); từ chối thì gỡ; đóng `completed` thì giữ tới khi người đó đồng
//! ý lại. Yêu cầu xoá đóng kèm bằng chứng. Cả SQLite và Postgres.

use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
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
    let body = json!({"outcome": outcome, "resolution": "Handled."});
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
        let app = app(test).await;
        let newsletter = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        grant(&app, "ada", &newsletter).await;
        let manual =
            submit(&app, json!({"kind": "delete", "details": "Delete my phone number."})).await;
        close(&app, &manual, "completed").await;

        let tenant = app.default_tenant();
        let ada = Uuid::from_u128(ADA);
        let exported = crate::requests::export(&tenant, ada).await.unwrap();
        let confirmed = &exported[0]["evidence"]["confirmed"];
        assert_eq!(confirmed["by"], Uuid::from_u128(DPO).to_string());
        assert!(confirmed["checked_at"].is_string());
        // Chỉ module `privacy` có dữ liệu (bỏ khỏi phần còn lại: sổ đồng ý là bằng chứng phải giữ).
        assert_eq!(confirmed["remaining"], json!({}));

        let pending = submit(&app, json!({"kind": "delete"})).await;
        let service = crate::service::PrivacyService::new(
            Outbox::standalone("privacy", crate::events::all()),
            crate::rules::Rules::vietnam().unwrap(),
            crate::service::KernelParts {
                export: app.modules().personal_data(),
                processors: Default::default(),
                retention: Default::default(),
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
        let exported = crate::requests::export(&tenant, ada).await.unwrap();
        let closed =
            exported.as_array().unwrap().iter().find(|row| row["id"] == pending.as_str()).unwrap();
        assert_eq!(closed["status"], "completed");
        assert_eq!(closed["evidence"]["account_deleted"]["event_id"], deleted.id.to_string());
        // Yêu cầu đã đóng trước đó giữ bằng chứng của nó.
        let first =
            exported.as_array().unwrap().iter().find(|row| row["id"] == manual.as_str()).unwrap();
        assert!(first["evidence"]["confirmed"].is_object());
    })
    .await
    .unwrap();
}
