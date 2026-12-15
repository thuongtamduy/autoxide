//! Trẻ em: thiếu đồng ý của cha mẹ / người giám hộ thì `has_consent` là `false`; đủ thì `true`; từ tuổi tự đồng ý cần
//! cả đồng ý của trẻ; rút của bất kỳ ai chấm dứt cả hai — trên database gate đang chọn.

use autoxide_kernel::time::{Date, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::{ADA, app, purpose, rest};
use crate::api::{Consents, Guardian, Subject, SubjectConsent, SubjectConsents};

/// Ngày sinh để hôm nay (giờ Việt Nam) người đó vừa tròn `years` tuổi được nửa năm.
fn born_years_ago(years: i32) -> String {
    let today = crate::rules::vietnam_date(Timestamp::now());
    let back = today.checked_add_months(-(years * 12 + 6)).unwrap();
    let date: Date = back;
    date.to_string()
}

#[tokio::test]
async fn tre_tu_bay_tuoi_can_ca_cha_me_va_tre() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = purpose(&app, "marketing.email").await;
        let purpose_id = created["id"].as_str().unwrap().to_owned();
        let ada = Uuid::from_u128(ADA);
        let consents = app.api::<dyn Consents>().unwrap();
        let tenant = app.default_tenant();

        // Ada là người dùng 10 tuổi.
        let body = json!({"kind": "user", "value": ada.to_string()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let body = json!({"birth_date": born_years_ago(10)});
        let (status, subject) = rest(&app, "PUT", &format!("/subjects/{ada}/birth-date"), "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{subject}");
        assert_eq!(subject["data"]["requires"], "guardian_and_subject");

        // Chỉ trẻ tự đồng ý: chưa đủ.
        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        let (_, state) = rest(&app, "PUT", &format!("/me/consents/{purpose_id}"), "ada", Some(grant)).await;
        assert_eq!(state["data"]["effective"], false, "{state}");
        assert!(!consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());

        // Cha / mẹ đồng ý: đủ.
        let by_parent = json!({
            "granted": true, "notice_version": 1, "channel": "paper", "evidence": "signed form 3",
            "guardian": {"relation": "parent", "name": "Ada's mother"},
        });
        let uri = format!("/subjects/{ada}/consents/{purpose_id}");
        let (status, state) = rest(&app, "PUT", &uri, "dpo", Some(by_parent.clone())).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!((state["data"]["guardian_granted"].as_bool(), state["data"]["effective"].as_bool()), (Some(true), Some(true)));
        assert!(consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());
        let (_, history) = rest(&app, "GET", &format!("/users/{ada}/consents/history"), "dpo", None).await;
        assert_eq!(history["data"][0]["party"], "guardian");
        assert_eq!(history["data"][0]["guardian_relation"], "parent");

        // Trẻ rút: chấm dứt cả đồng ý của cha mẹ.
        let withdraw = json!({"granted": false, "notice_version": 1, "channel": "web"});
        rest(&app, "PUT", &format!("/me/consents/{purpose_id}"), "ada", Some(withdraw)).await;
        assert!(!consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());
        let (_, listed) = rest(&app, "GET", &format!("/subjects/{ada}/consents"), "dpo", None).await;
        assert_eq!(listed["data"][0]["guardian_granted"], false, "{listed}");

        // Quan hệ sai: 422.
        let wrong = json!({"granted": true, "notice_version": 1, "channel": "paper", "guardian": {"relation": "aunt", "name": "x"}});
        let (status, _) = rest(&app, "PUT", &uri, "dpo", Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Thành niên (ghi ngày sinh 20 năm trước): chỉ cần đồng ý của chính người đó.
        let body = json!({"birth_date": born_years_ago(20)});
        rest(&app, "PUT", &format!("/subjects/{ada}/birth-date"), "dpo", Some(body)).await;
        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        rest(&app, "PUT", &format!("/me/consents/{purpose_id}"), "ada", Some(grant)).await;
        assert!(consents.has_consent(&tenant, ada, "marketing.email").await.unwrap());
        // Xoá ngày sinh: như thành niên.
        let body = json!({"birth_date": null});
        let (_, cleared) = rest(&app, "PUT", &format!("/subjects/{ada}/birth-date"), "dpo", Some(body)).await;
        assert_eq!(cleared["data"]["requires"], "subject");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tre_duoi_bay_tuoi_chi_can_cha_me() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        purpose(&app, "photos").await;
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let tenant = app.default_tenant();
        let child = Subject::Contact(Uuid::from_u128(0xc41d));
        let id = consents.subject_id(&tenant, &child).await.unwrap();
        let body = json!({"birth_date": born_years_ago(5)});
        let (_, subject) =
            rest(&app, "PUT", &format!("/subjects/{id}/birth-date"), "dpo", Some(body)).await;
        assert_eq!(subject["data"]["requires"], "guardian");

        // Chưa có gì: false. Ghi thay mà không phải người giám hộ: vẫn false.
        assert!(!consents.has_subject_consent(&tenant, &child, "photos").await.unwrap());
        let own = SubjectConsent::new("photos", true, 1, "web");
        assert!(!consents.record_subject_consent(&tenant, &child, own).await.unwrap());
        assert!(!consents.has_subject_consent(&tenant, &child, "photos").await.unwrap());
        // Người giám hộ đồng ý: true.
        let guardian = SubjectConsent::new("photos", true, 1, "paper")
            .by_guardian(Guardian::new("guardian", "Court-appointed guardian"));
        assert!(consents.record_subject_consent(&tenant, &child, guardian).await.unwrap());
        assert!(consents.has_subject_consent(&tenant, &child, "photos").await.unwrap());
        // Người giám hộ rút: false.
        let withdraw = SubjectConsent::new("photos", false, 1, "paper")
            .by_guardian(Guardian::new("guardian", "Court-appointed guardian"));
        assert!(!consents.record_subject_consent(&tenant, &child, withdraw).await.unwrap());
        assert!(!consents.has_subject_consent(&tenant, &child, "photos").await.unwrap());
    })
    .await
    .unwrap();
}
