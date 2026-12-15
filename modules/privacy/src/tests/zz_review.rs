#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! TẠM — kiểm độc lập, không commit.
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::{ADA, ALL, app, events, purpose, rest};
use crate::api::Consents;

fn born_years_ago(years: i32) -> String {
    let today = crate::rules::vietnam_date(Timestamp::now());
    let back: Date = today.checked_add_months(-(years * 12 + 6)).unwrap();
    back.to_string()
}

/// T1: người thành niên phản đối; nhân sự ghi "đồng ý của người giám hộ" (không kiểm tuổi) → phản đối bị gỡ.
#[tokio::test]
async fn t1_guardian_grant_go_phan_doi_cua_nguoi_thanh_nien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let p = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let ada = Uuid::from_u128(ADA);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        let grant = json!({"granted": true, "notice_version": 1});
        let (s, _) = rest(&app, "PUT", &format!("/me/consents/{p}"), "ada", Some(grant)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let (s, b) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "object", "purpose_id": p}))).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let by_parent = json!({"granted": true, "notice_version": 1, "channel": "paper",
            "guardian": {"relation": "parent", "name": "Someone"}});
        let (s, st) = rest(&app, "PUT", &format!("/subjects/{ada}/consents/{p}"), "dpo", Some(by_parent)).await;
        assert_eq!(s, StatusCode::OK, "{st}");
        println!("T1 state after guardian grant: {st}");
        let has = consents.has_consent(&tenant, ada, "newsletter").await.unwrap();
        println!("T1 has_consent after adult's objection + guardian grant = {has}");
        assert!(has, "PHẢN VÍ DỤ không tái hiện");
    }).await.unwrap();
}

/// T5: trẻ 10 tuổi (cần cả hai) phản đối; cha mẹ đồng ý lại → phản đối của trẻ bị gỡ, đồng ý cũ của trẻ tính lại.
#[tokio::test]
async fn t5_cha_me_go_phan_doi_cua_tre() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let p = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let ada = Uuid::from_u128(ADA);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(json!({"kind": "user", "value": ada.to_string()}))).await;
        rest(&app, "PUT", &format!("/subjects/{ada}/birth-date"), "dpo", Some(json!({"birth_date": born_years_ago(10)}))).await;
        let by_parent = json!({"granted": true, "notice_version": 1, "channel": "paper",
            "guardian": {"relation": "parent", "name": "Mom"}});
        rest(&app, "PUT", &format!("/me/consents/{p}"), "ada", Some(json!({"granted": true, "notice_version": 1}))).await;
        rest(&app, "PUT", &format!("/subjects/{ada}/consents/{p}"), "dpo", Some(by_parent.clone())).await;
        assert!(consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let (s, b) = rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "object", "purpose_id": p}))).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert!(!consents.has_consent(&tenant, ada, "newsletter").await.unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        rest(&app, "PUT", &format!("/subjects/{ada}/consents/{p}"), "dpo", Some(by_parent)).await;
        let has = consents.has_consent(&tenant, ada, "newsletter").await.unwrap();
        println!("T5 has_consent after child's objection + parent's re-grant only = {has}");
        assert!(has, "PHẢN VÍ DỤ không tái hiện");
    }).await.unwrap();
}

/// T2: khách "one" chiếm ID người dùng của khách "two" làm chủ thể `user` → khách "two" không đăng ký được.
#[tokio::test]
async fn t2_chiem_id_nguoi_dung_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one").tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .build().await.unwrap();
        let victim = Uuid::from_u128(0xd2).to_string();
        let (s, b) = rest(&app, "POST", "/subjects/resolve", "dpo-one", Some(json!({"kind": "user", "value": victim}))).await;
        println!("T2 tenant one squats: {s} {b}");
        let (s, b) = rest(&app, "POST", "/subjects/resolve", "dpo-two", Some(json!({"kind": "user", "value": victim}))).await;
        println!("T2 tenant two own user: {s} {b}");
        assert_ne!(s, StatusCode::OK, "PHẢN VÍ DỤ không tái hiện");
    }).await.unwrap();
}

/// T3/T4: link rút sau khi xoá chủ thể tạo lại trạng thái; event gắn kind `user`, `user_id` = ID chủ thể đã xoá.
/// Gọi lại link N lần: N dòng sổ + N event.
#[tokio::test]
async fn t3_link_sau_khi_xoa_va_goi_lap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let p = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(json!({"kind": "email", "value": "x@example.com"}))).await;
        let id = found["data"]["id"].as_str().unwrap().to_owned();
        rest(&app, "PUT", &format!("/subjects/{id}/consents/{p}"), "dpo", Some(json!({"granted": true, "notice_version": 1, "channel": "email"}))).await;
        let (_, t) = rest(&app, "GET", &format!("/subjects/{id}/withdrawal-token?purpose_id={p}"), "dpo", None).await;
        let token = t["data"]["token"].as_str().unwrap().to_owned();
        let (s, _) = rest(&app, "DELETE", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let before = events(app.database()).await.len();
        for _ in 0..5 {
            let r = app.request(Method::POST, "/api/v1/privacy/withdrawals").json(json!({"token": token})).send().await.unwrap();
            assert_eq!(r.status_code(), StatusCode::OK);
        }
        let after = events(app.database()).await.len();
        println!("T4 events added by 5 link calls after erase: {}", after - before);
        let (_, listed) = rest(&app, "GET", &format!("/subjects/{id}/consents"), "dpo", None).await;
        println!("T3 consent states of erased subject: {listed}");
        let rows: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database()).read()
                .sql("SELECT payload FROM privacy_events WHERE name = 'privacy.consent_recorded'").all().await.unwrap()
        };
        println!("T3 last consent event: {}", rows.last().unwrap().0);
    }).await.unwrap();
}
