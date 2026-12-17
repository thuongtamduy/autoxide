//! Địa chỉ nhận tin về kết quả yêu cầu: chỉ giữ cho người không tài khoản hay người gửi thay, không ra API / event,
//! trả qua `OutcomeRecipients`, xoá sau khi yêu cầu đóng quá hạn giữ và khi chủ thể bị xoá — trên database gate chọn.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::{app, rest};
use crate::api::{OutcomeRecipients, Subject, SubjectConsents};
use crate::service::PrivacyService;

const ADDRESS: &str = "guardian.walkin@example.com";

/// Dòng yêu cầu đóng `days` ngày trước (đẩy lùi `closed_at` để thử hạn giữ).
async fn closed_days_ago(app: &autoxide_testkit::TestApp, request: &str, days: i64) {
    let at = Timestamp::now() - Duration::from_hours(24 * days);
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .update::<crate::entity::Request>()
        .set(crate::entity::Request::CLOSED_AT, Some(at))
        .filter(crate::entity::Request::ID.eq(request.parse::<Uuid>().unwrap()))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

/// Người không tài khoản gửi yêu cầu bằng link kèm địa chỉ: địa chỉ không ra API / event, `OutcomeRecipients` trả nó
/// tới khi yêu cầu đóng quá hạn giữ; địa chỉ sai dạng là 422.
#[tokio::test]
async fn nguoi_khong_tai_khoan_de_lai_dia_chi_nhan_tin() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "email", "value": "walk.in@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let subject = found["data"]["id"].as_str().unwrap().to_owned();
        let (_, token) =
            rest(&app, "GET", &format!("/subjects/{subject}/request-token"), "dpo", None).await;
        let token = token["data"]["token"].as_str().unwrap().to_owned();
        let post = |body: serde_json::Value| {
            let app = &app;
            async move {
                app.request(
                    autoxide_testkit::http::Method::POST,
                    "/api/v1/privacy/subject-requests",
                )
                .json(body)
                .send()
                .await
                .unwrap()
            }
        };

        let bad =
            post(json!({"token": token, "kind": "access", "contact_email": "not an email"})).await;
        assert_eq!(bad.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", bad.json());
        let answer =
            post(json!({"token": token, "kind": "access", "contact_email": ADDRESS})).await;
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
        let request = answer.json()["data"]["id"].as_str().unwrap().to_owned();
        assert!(!answer.json().to_string().contains(ADDRESS));

        // Không lộ qua REST của nhân sự, trang trạng thái, hay event.
        let (_, staff) = rest(&app, "GET", &format!("/requests/{request}"), "dpo", None).await;
        assert!(!staff.to_string().contains(ADDRESS), "{staff}");
        let status = app
            .request(
                autoxide_testkit::http::Method::POST,
                "/api/v1/privacy/subject-requests/status",
            )
            .json(json!({"token": token}))
            .send()
            .await
            .unwrap()
            .json();
        assert!(!status.to_string().contains(ADDRESS), "{status}");
        let close = json!({"outcome": "completed", "resolution": "Sent to you."});
        let (code, closed) =
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
        assert_eq!(code, StatusCode::OK, "{closed}");
        let events: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT payload FROM privacy_events")
            .all()
            .await
            .unwrap();
        assert!(events.iter().all(|(text,)| !text.contains(ADDRESS)), "địa chỉ lọt vào event");

        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        let tenant = app.default_tenant();
        let id: Uuid = request.parse().unwrap();
        let recipient = recipients.outcome_recipient(&tenant, id).await.unwrap().unwrap();
        assert_eq!(recipient.email, ADDRESS);
        assert!(!format!("{recipient:?}").contains(ADDRESS), "Debug không in địa chỉ");

        // Đóng chưa quá hạn giữ: còn. Đóng đã 2 ngày: job dọn xoá.
        let sweep = autoxide_testkit::all_tenants(app.database());
        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 0);
        closed_days_ago(&app, &request, 2).await;
        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 1);
        assert!(recipients.outcome_recipient(&tenant, id).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Người dùng có tài khoản tự gửi không người giám hộ: địa chỉ không được lưu (họ được báo qua tài khoản). Trẻ em có
/// người giám hộ ghi qua nhân sự: lưu. Xoá chủ thể thì địa chỉ mất ngay, kể cả khi yêu cầu chưa đóng.
#[tokio::test]
async fn chi_giu_dia_chi_khi_co_nguoi_can_no_va_xoa_khi_chu_the_bi_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        let own = json!({"kind": "access", "contact_email": ADDRESS});
        let (status, created) = rest(&app, "POST", "/me/requests", "ada", Some(own)).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id: Uuid = created["data"]["id"].as_str().unwrap().parse().unwrap();
        assert!(recipients.outcome_recipient(&tenant, id).await.unwrap().is_none());

        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let child =
            consents.subject_id(&tenant, &Subject::Contact(Uuid::from_u128(0xc41d))).await.unwrap();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        let (status, _) = rest(
            &app,
            "PUT",
            &format!("/subjects/{child}/birth-date"),
            "dpo",
            Some(json!({"birth_date": born})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let record = json!({
            "user_id": child, "kind": "access", "channel": "paper", "contact_email": ADDRESS,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let (status, recorded) = rest(&app, "POST", "/requests", "dpo", Some(record)).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        let request: Uuid = recorded["data"]["id"].as_str().unwrap().parse().unwrap();
        assert!(!recorded.to_string().contains(ADDRESS));
        let recipient = recipients.outcome_recipient(&tenant, request).await.unwrap().unwrap();
        assert_eq!(recipient.email, ADDRESS);

        let (status, _) = rest(&app, "DELETE", &format!("/subjects/{child}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(recipients.outcome_recipient(&tenant, request).await.unwrap().is_none());
    })
    .await
    .unwrap();
}
