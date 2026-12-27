//! Ghi ngày sinh ngoài đường của nhân sự: người dùng tự khai (một lần), module khác ghi qua trait — trên database
//! gate đang chọn.

use autoxide_kernel::privacy::Subject;
use autoxide_kernel::time::Date;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::{ADA, app, born_years_ago, rest};
use crate::api::Subjects;

#[tokio::test]
async fn nguoi_dung_tu_khai_ngay_sinh_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let born = born_years_ago(4).to_string();
        let body = json!({"birth_date": born});
        let (status, me) = rest(&app, "PUT", "/me/birth-date", "ada", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{me}");
        assert_eq!(
            (
                me["data"]["id"].as_str(),
                me["data"]["birth_date"].as_str(),
                me["data"]["requires"].as_str()
            ),
            (
                Some(Uuid::from_u128(ADA).to_string().as_str()),
                Some(born.as_str()),
                Some("guardian")
            )
        );
        // Khai lại đúng ngày: không đổi gì; ngày khác (trẻ em tự thành người lớn): 409.
        let (status, _) = rest(&app, "PUT", "/me/birth-date", "ada", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) =
            rest(&app, "PUT", "/me/birth-date", "ada", Some(json!({"birth_date": "1990-01-01"})))
                .await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("privacy.birth_date_recorded"))
        );
        let (status, _) =
            rest(&app, "PUT", "/me/birth-date", "bob", Some(json!({"birth_date": "2999-01-01"})))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Nhân sự vẫn sửa được.
        let id = Uuid::from_u128(ADA);
        let (status, fixed) = rest(
            &app,
            "PUT",
            &format!("/subjects/{id}/birth-date"),
            "dpo",
            Some(json!({"birth_date": "1990-01-01"})),
        )
        .await;
        assert_eq!((status, fixed["data"]["requires"].as_str()), (StatusCode::OK, Some("subject")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn module_khac_ghi_ngay_sinh_qua_trait() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let subjects = app.api::<dyn Subjects>().unwrap();
        let tenant = app.default_tenant();
        let bob = Uuid::from_u128(super::BOB);
        let child = born_years_ago(4);
        subjects.record_birth_date(&tenant, &Subject::User(bob), child).await.unwrap();
        let (_, got) = rest(&app, "GET", &format!("/subjects/{bob}"), "dpo", None).await;
        assert_eq!(got["data"]["birth_date"], child.to_string());
        // Module được ghi đè (đã tự kiểm tuổi); ngày ở tương lai bị từ chối.
        let adult = Date::new(1980, 1, 1).unwrap();
        subjects.record_birth_date(&tenant, &Subject::User(bob), adult).await.unwrap();
        let (_, got) = rest(&app, "GET", &format!("/subjects/{bob}"), "dpo", None).await;
        assert_eq!(got["data"]["birth_date"], "1980-01-01");
        let future = Date::new(2999, 1, 1).unwrap();
        let error =
            subjects.record_birth_date(&tenant, &Subject::User(bob), future).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "birth_date");
        // Chủ thể email cũng ghi được (đăng ký lần đầu).
        let email = Subject::Email("kid@example.com".to_owned());
        subjects.record_birth_date(&tenant, &email, child).await.unwrap();
        let id = subjects.subject_id(&tenant, &email).await.unwrap();
        let (_, got) = rest(&app, "GET", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(got["data"]["requires"], "guardian");
    })
    .await
    .unwrap();
}
