//! Xác nhận địa chỉ nhận tin chạy ĐỒNG THỜI với xoá chủ thể và với job dọn địa chỉ, trên database gate chọn (SQLite:
//! lần ghi xếp hàng; Postgres: khoá dòng thật). Bất kể thứ tự: địa chỉ của chủ thể đã xoá không còn gì trên dòng (kể cả
//! người / lý do xác nhận, dấu đếm thư), không có người nhận kết quả; địa chỉ còn hạn không bị job xoá mất khi vừa được
//! xác nhận; địa chỉ quá hạn không bao giờ thành "đã xác nhận".

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::contact_confirm::{GUARDIAN, child, hours_ago, post_confirm, record_for_guardian};
use super::{app, rest};
use crate::api::{ContactConfirmations, OutcomeRecipients};
use crate::entity::Request;
use crate::service::PrivacyService;

/// Số vòng mỗi bài: đủ để Postgres gặp cả hai thứ tự khoá.
const ROUNDS: u128 = 6;

async fn row(app: &TestApp, request: Uuid) -> Request {
    autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<Request>()
        .filter(Request::ID.eq(request))
        .one()
        .await
        .unwrap()
        .unwrap()
}

/// Không còn gì của địa chỉ trên dòng, và không ai nhận kết quả.
async fn assert_wiped(app: &TestApp, request: Uuid) {
    let row = row(app, request).await;
    assert_eq!(row.contact_email, None, "địa chỉ còn trên dòng");
    assert_eq!(row.contact_locale, None);
    assert_eq!((row.contact_confirm_by, row.contact_confirmed_at), (None, None));
    assert_eq!((row.contact_confirmed_by, row.contact_confirm_reason), (None, None));
    assert_eq!(row.contact_counted_at, None, "dấu đếm thư còn trên dòng không địa chỉ");
    let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
    assert!(recipients.outcome_recipient(&app.default_tenant(), request).await.unwrap().is_none());
    let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
    assert!(
        confirmations.contact_confirmation(&app.default_tenant(), request).await.unwrap().is_none()
    );
}

/// Xác nhận bằng token, nhân sự xác nhận thay và xoá chủ thể cùng lúc: mỗi bên hoặc xong hẳn hoặc báo lỗi rõ (token
/// không hợp lệ / không còn địa chỉ), không lỗi 500; sau cùng dòng sạch địa chỉ.
#[tokio::test]
async fn xac_nhan_dong_thoi_voi_xoa_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        for round in 0..ROUNDS {
            let kid = child(&app, 0xc500 + round).await;
            let request = record_for_guardian(&app, kid, GUARDIAN).await;
            let close = json!({"outcome": "completed", "resolution": "Done."});
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
            let mail = confirmations.contact_confirmation(&tenant, request).await.unwrap().unwrap();
            let staff_confirm = json!({"reason": "Came in person."});
            let (confirm_uri, erase_uri) =
                (format!("/requests/{request}/contact/confirm"), format!("/subjects/{kid}/erase"));
            let ((token, _), (staff, staff_body), (erased, _)) = tokio::join!(
                post_confirm(&app, &mail.token),
                rest(&app, "POST", &confirm_uri, "dpo", Some(staff_confirm)),
                rest(&app, "POST", &erase_uri, "dpo", Some(json!({"skip_modules": true}))),
            );
            assert!(erased.is_success(), "vòng {round}: xoá {erased}");
            assert!(
                [StatusCode::OK, StatusCode::BAD_REQUEST].contains(&token),
                "vòng {round}: token {token}"
            );
            assert!(
                [StatusCode::OK, StatusCode::CONFLICT].contains(&staff),
                "vòng {round}: nhân sự {staff} {staff_body}"
            );
            assert_wiped(&app, request).await;
        }
    })
    .await
    .unwrap();
}

/// Thư xác nhận của yêu cầu qua link (đếm vào hạn mức, ghi dấu `contact_counted_at`) dựng cùng lúc với xoá chủ thể:
/// dấu đếm không ở lại trên dòng đã mất địa chỉ.
#[tokio::test]
async fn thu_xac_nhan_dong_thoi_voi_xoa_chu_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        for round in 0..ROUNDS {
            let email = format!("kid.race.{round}@example.com");
            let body = json!({"kind": "email", "value": email});
            let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
            let kid = found["data"]["id"].as_str().unwrap().to_owned();
            let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
            let body = json!({"birth_date": born});
            rest(&app, "PUT", &format!("/subjects/{kid}/birth-date"), "dpo", Some(body)).await;
            let (_, issued) =
                rest(&app, "GET", &format!("/subjects/{kid}/request-token"), "dpo", None).await;
            let body = json!({
                "token": issued["data"]["token"], "kind": "access",
                "contact_email": format!("parent.race.{round}@example.com"),
                "guardian": {"relation": "parent", "name": "A Parent"},
            });
            let answer = app
                .request(Method::POST, "/api/v1/privacy/subject-requests")
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
            let request: Uuid = answer.json()["data"]["id"].as_str().unwrap().parse().unwrap();
            let erase_uri = format!("/subjects/{kid}/erase");
            let (mail, (erased, _)) = tokio::join!(
                confirmations.contact_confirmation(&tenant, request),
                rest(&app, "POST", &erase_uri, "dpo", Some(json!({"skip_modules": true}))),
            );
            mail.unwrap();
            assert!(erased.is_success(), "vòng {round}: xoá {erased}");
            assert_wiped(&app, request).await;
            // Thứ tự hẹp nhất, dựng tất định: bên gửi thư đã đọc địa chỉ, chủ thể bị xoá, rồi mới ghi dấu đếm.
            let service = super::subject_requests::service(&app);
            let email = format!("parent.race.{round}@example.com");
            assert!(service.count_confirmation(&tenant, request, &email).await.unwrap());
            assert_wiped(&app, request).await;
        }
    })
    .await
    .unwrap();
}

/// Job dọn chạy cùng lúc với xác nhận: địa chỉ còn hạn (yêu cầu đã đóng hai ngày) được xác nhận và giữ lại — job không
/// xoá mất địa chỉ vừa xác nhận; địa chỉ đã quá hạn bị xoá và không bao giờ thành đã xác nhận, dù bằng token hay nhân
/// sự.
#[tokio::test]
async fn xac_nhan_dong_thoi_voi_job_don() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let sweep = autoxide_testkit::all_tenants(app.database());
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let service = super::subject_requests::service(&app);
        let kid = child(&app, 0xc520).await;
        for round in 0..ROUNDS {
            let live = record_for_guardian(&app, kid, &format!("live.{round}@example.com")).await;
            let close = json!({"outcome": "rejected", "resolution": "Not ours."});
            rest(&app, "POST", &format!("/requests/{live}/close"), "dpo", Some(close)).await;
            hours_ago(&app, live, "closed_at", 48).await;
            let mail = confirmations.contact_confirmation(&tenant, live).await.unwrap().unwrap();

            let stale = record_for_guardian(&app, kid, GUARDIAN).await;
            let staff_stale = record_for_guardian(&app, kid, "staff.stale@example.com").await;
            // Hạn xác nhận vừa qua (giây chẵn, như trong token).
            let past = Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() - 2).unwrap();
            let transaction = sweep.begin_write().await.unwrap();
            transaction
                .update::<Request>()
                .set(Request::CONTACT_CONFIRM_BY, Some(past))
                .filter(Request::ID.is_in([stale, staff_stale]))
                .exec()
                .await
                .unwrap();
            transaction.commit().await.unwrap();
            let stale_token = service
                .sign_contact_token(&tenant, stale, past.as_unix_seconds(), GUARDIAN)
                .await
                .unwrap();

            let reason = json!({"reason": "Came in person."});
            let staff_uri = format!("/requests/{staff_stale}/contact/confirm");
            let (purged, (live_status, live_body), (stale_status, _), (staff_status, _)) = tokio::join!(
                PrivacyService::purge_contacts(&sweep),
                post_confirm(&app, &mail.token),
                post_confirm(&app, &stale_token),
                rest(&app, "POST", &staff_uri, "dpo", Some(reason)),
            );
            purged.unwrap();
            assert_eq!(live_status, StatusCode::OK, "vòng {round}: {live_body}");
            assert_eq!(stale_status, StatusCode::BAD_REQUEST, "vòng {round}");
            assert_eq!(staff_status, StatusCode::CONFLICT, "vòng {round}");
            let kept = row(&app, live).await;
            assert!(kept.contact_email.is_some(), "vòng {round}: job xoá mất địa chỉ vừa xác nhận");
            assert!(kept.contact_confirmed_at.is_some());
            PrivacyService::purge_contacts(&sweep).await.unwrap();
            assert_wiped(&app, stale).await;
            assert_wiped(&app, staff_stale).await;
            assert!(row(&app, live).await.contact_email.is_some(), "vòng {round}: giữ thêm một ngày");
        }
    })
    .await
    .unwrap();
}
