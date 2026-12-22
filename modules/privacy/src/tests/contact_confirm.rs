//! Xác nhận địa chỉ nhận tin của yêu cầu (double opt-in), trên database gate chọn: địa chỉ không phải của chính chủ thể
//! chỉ nhận thư xác nhận tới khi được xác nhận; token sai / hết hạn / của địa chỉ đã gỡ bị từ chối; quá hạn thì job dọn
//! xoá; yêu cầu đã có kết quả thì xác nhận xong ghi lại event kết quả; tối đa 3 thư xác nhận mỗi địa chỉ mỗi ngày.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::Subject;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{app, events, rest};
use crate::api::{ContactConfirmations, OutcomeRecipients, Subjects};
use crate::entity::Request;
use crate::service::PrivacyService;

pub(super) const GUARDIAN: &str = "parent.of.kid@example.com";

/// Gửi `token` tới endpoint xác nhận; trả trạng thái và thân.
pub(super) async fn post_confirm(app: &TestApp, token: &str) -> (StatusCode, Value) {
    let answer = app
        .request(Method::POST, "/api/v1/privacy/request-contacts/confirm")
        .json(json!({"token": token}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Lấy thư xác nhận của yêu cầu `request` (như bên gửi thư) và xác nhận bằng token trong đó.
pub(super) async fn confirm(app: &TestApp, request: Uuid) {
    let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
    let mail = confirmations
        .contact_confirmation(&app.default_tenant(), request)
        .await
        .unwrap()
        .expect("a confirmation mail is due");
    let (status, body) = post_confirm(app, &mail.token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["request_id"], request.to_string());
}

/// Chủ thể trẻ em không tài khoản (ngày sinh 5 năm trước); trả ID.
pub(super) async fn child(app: &TestApp, contact: u128) -> Uuid {
    let consents = app.api::<dyn Subjects>().unwrap();
    let tenant = app.default_tenant();
    let child =
        consents.subject_id(&tenant, &Subject::Contact(Uuid::from_u128(contact))).await.unwrap();
    let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
    let body = json!({"birth_date": born});
    let (status, _) =
        rest(app, "PUT", &format!("/subjects/{child}/birth-date"), "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    child
}

/// Nhân sự ghi yêu cầu của người giám hộ cho trẻ `subject`, kèm địa chỉ `email`; trả ID yêu cầu.
pub(super) async fn record_for_guardian(app: &TestApp, subject: Uuid, email: &str) -> Uuid {
    let body = json!({
        "user_id": subject, "kind": "access", "channel": "paper", "contact_email": email,
        "guardian": {"relation": "parent", "name": "A Parent"},
    });
    let (status, recorded) = rest(app, "POST", "/requests", "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{recorded}");
    recorded["data"]["id"].as_str().unwrap().parse().unwrap()
}

async fn confirm_by(app: &TestApp, request: Uuid) -> Option<Timestamp> {
    autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<Request>()
        .filter(Request::ID.eq(request))
        .one()
        .await
        .unwrap()
        .and_then(|row| row.contact_confirm_by)
}

/// Địa chỉ người giám hộ: event chỉ mang ID, thư xác nhận mang token và ID yêu cầu (Debug không in địa chỉ / token),
/// chưa xác nhận thì không có người nhận kết quả; token giả, sửa một ký tự, ký cho địa chỉ khác bị từ chối cùng lỗi; xác nhận
/// xong thì có, gọi lại vô hại, thư xác nhận không còn.
#[tokio::test]
async fn dia_chi_nguoi_giam_ho_can_xac_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let kid = child(&app, 0xc41a).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        assert!(recipients.outcome_recipient(&tenant, request).await.unwrap().is_none());
        assert!(confirm_by(&app, request).await.is_some());
        assert!(events(app.database()).await.contains(&"privacy.request_contact_added".to_owned()));
        let payloads: Vec<(String,)> = {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT payload FROM privacy_events WHERE name = 'privacy.request_contact_added'")
                .all()
                .await
                .unwrap()
        };
        assert_eq!(payloads.len(), 1);
        assert!(!payloads[0].0.contains(GUARDIAN), "địa chỉ lọt vào event");
        assert!(payloads[0].0.contains(&request.to_string()));

        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let mail = confirmations.contact_confirmation(&tenant, request).await.unwrap().unwrap();
        assert_eq!(mail.email, GUARDIAN);
        assert_eq!(mail.request_id, request);
        assert!(mail.link.is_none());
        let debug = format!("{mail:?}");
        assert!(!debug.contains(GUARDIAN) && !debug.contains(&mail.token), "{debug}");

        // Token hỏng: cùng một lỗi, không báo "hết hạn".
        let mut tampered = mail.token.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == '0' { '1' } else { '0' });
        for bad in ["", "c1.x.y.z", tampered.as_str()] {
            let (status, body) = post_confirm(&app, bad).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
            assert_eq!(body["code"], "privacy.invalid_contact_token", "{bad}");
        }
        // Token ký cho địa chỉ khác (cùng yêu cầu, cùng hạn): không khớp địa chỉ đang giữ.
        let service = super::subject_requests::service(&app);
        let expires = confirm_by(&app, request).await.unwrap().as_unix_seconds();
        let forged = service
            .sign_contact_token(&tenant, request, expires, "someone.else@example.com")
            .await
            .unwrap();
        let (_, body) = post_confirm(&app, &forged).await;
        assert_eq!(body["code"], "privacy.invalid_contact_token");

        let (status, body) = post_confirm(&app, &mail.token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(confirm_by(&app, request).await, None);
        let recipient = recipients.outcome_recipient(&tenant, request).await.unwrap().unwrap();
        assert_eq!(recipient.email, GUARDIAN);
        let (status, _) = post_confirm(&app, &mail.token).await;
        assert_eq!(status, StatusCode::OK, "gọi lại vô hại");
        assert!(confirmations.contact_confirmation(&tenant, request).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Không xác nhận kịp: token báo hết hạn, job dọn xoá địa chỉ, không thư xác nhận nào nữa, token cũ thành không hợp lệ.
#[tokio::test]
async fn qua_han_xac_nhan_thi_xoa_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let kid = child(&app, 0xc41b).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let service = super::subject_requests::service(&app);
        // Đẩy lùi hạn xác nhận về quá khứ, ký token đúng hạn đó.
        let past = Timestamp::from_unix_seconds(Timestamp::now().as_unix_seconds() - 60).unwrap();
        let sweep = autoxide_testkit::all_tenants(app.database());
        let transaction = sweep.begin_write().await.unwrap();
        transaction
            .update::<Request>()
            .set(Request::CONTACT_CONFIRM_BY, Some(past))
            .filter(Request::ID.eq(request))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let token = service
            .sign_contact_token(&tenant, request, past.as_unix_seconds(), GUARDIAN)
            .await
            .unwrap();
        let (status, body) = post_confirm(&app, &token).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "privacy.contact_token_expired");
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        assert!(confirmations.contact_confirmation(&tenant, request).await.unwrap().is_none());

        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 1);
        let row = sweep
            .read()
            .find::<Request>()
            .filter(Request::ID.eq(request))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!((row.contact_email, row.contact_confirm_by), (None, None));
        let (_, body) = post_confirm(&app, &token).await;
        assert_eq!(body["code"], "privacy.invalid_contact_token");
    })
    .await
    .unwrap();
}

/// Yêu cầu đã gia hạn rồi đóng trước khi người giám hộ xác nhận: xác nhận xong ghi lại event kết quả mới nhất (một
/// lần, `completed`), để thư tới địa chỉ vừa xác nhận. Địa chỉ của chính chủ thể (khớp sổ, không người giám hộ) không cần
/// xác nhận: dùng được ngay, không event xin xác nhận.
#[tokio::test]
async fn xac_nhan_sau_khi_dong_thi_bao_lai_ket_qua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let kid = child(&app, 0xc41c).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let path = format!("/requests/{request}");
        let extend = json!({"days": 5, "reason": "Needs the processor."});
        let (status, _) = rest(&app, "POST", &format!("{path}/extend"), "dpo", Some(extend)).await;
        assert_eq!(status, StatusCode::OK);
        let close = json!({"outcome": "completed", "resolution": "Sent."});
        let (status, _) = rest(&app, "POST", &format!("{path}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK);
        let outcomes = |app: &TestApp| {
            let database = app.database().clone();
            async move {
                events(&database)
                    .await
                    .into_iter()
                    .filter(|name| name == "privacy.request_outcome")
                    .count()
            }
        };
        assert_eq!(outcomes(&app).await, 2);
        confirm(&app, request).await;
        assert_eq!(outcomes(&app).await, 3);
        {
            use autoxide_kernel::unstable::db::SqlQueries as _;
            let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
                .read()
                .sql("SELECT payload FROM privacy_events WHERE name = 'privacy.request_outcome' ORDER BY id")
                .all()
                .await
                .unwrap();
            let last: Value = serde_json::from_str(&rows[2].0).unwrap();
            assert_eq!(last["outcome"], "completed");
        }

        // Địa chỉ của chính chủ thể không tài khoản, nhân sự ghi thay không người giám hộ: không cần xác nhận.
        let own = "walk.in.own@example.com";
        let (_, found) =
            rest(&app, "POST", "/subjects/resolve", "dpo", Some(json!({"kind": "email", "value": own})))
                .await;
        let subject: Uuid = found["data"]["id"].as_str().unwrap().parse().unwrap();
        let before = events(app.database()).await.len();
        let body = json!({"user_id": subject, "kind": "access", "channel": "paper", "contact_email": own});
        let (status, recorded) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        let walk_in: Uuid = recorded["data"]["id"].as_str().unwrap().parse().unwrap();
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        assert_eq!(recipients.outcome_recipient(&tenant, walk_in).await.unwrap().unwrap().email, own);
        let added = events(app.database()).await;
        assert!(!added[before..].contains(&"privacy.request_contact_added".to_owned()), "{added:?}");
        // Địa chỉ khác của người đó (không khớp sổ): phải xác nhận.
        let body = json!({"user_id": subject, "kind": "access", "channel": "paper", "contact_email": "other@example.com"});
        let (_, recorded) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        let other: Uuid = recorded["data"]["id"].as_str().unwrap().parse().unwrap();
        assert!(recipients.outcome_recipient(&tenant, other).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

/// Yêu cầu qua link có người giám hộ: địa chỉ phải xác nhận; tối đa 3 thư xác nhận mỗi địa chỉ mỗi ngày cho yêu cầu qua
/// link hay `me/requests` (thứ tư không có thư). Yêu cầu nhân sự ghi không bị đếm: người lạ cầm link không đốt được thư của địa chỉ thật.
#[tokio::test]
async fn han_muc_thu_xac_nhan_tru_yeu_cau_nhan_su_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let body = json!({"kind": "email", "value": "kid.mail@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let kid = found["data"]["id"].as_str().unwrap().to_owned();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        let (status, _) = rest(
            &app,
            "PUT",
            &format!("/subjects/{kid}/birth-date"),
            "dpo",
            Some(json!({"birth_date": born})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, issued) =
            rest(&app, "GET", &format!("/subjects/{kid}/request-token"), "dpo", None).await;
        let token = issued["data"]["token"].as_str().unwrap().to_owned();
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        for round in 0..4 {
            let body = json!({
                "token": token, "kind": "access", "contact_email": GUARDIAN,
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
            assert!(recipients.outcome_recipient(&tenant, request).await.unwrap().is_none());
            let mail = confirmations.contact_confirmation(&tenant, request).await.unwrap();
            assert_eq!(mail.is_some(), round < 3, "lần {round}");
            // Event của yêu cầu đầu giao lại (hai lần): vẫn có thư, không tốn thêm lượt.
            if round == 0 {
                for _ in 0..2 {
                    let again = confirmations.contact_confirmation(&tenant, request).await.unwrap();
                    assert!(again.is_some(), "giao lại");
                }
            }
        }
        // Tài khoản tự gửi thay trẻ (`me/requests`): cũng bị đếm — địa chỉ này đã hết lượt hôm nay; địa chỉ mới có 3 lượt.
        let body = json!({"birth_date": born});
        let (status, _) = rest(&app, "PUT", "/me/birth-date", "bob", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        for (round, email) in
            [GUARDIAN, "x@example.com", "x@example.com", "x@example.com", "x@example.com"]
                .into_iter()
                .enumerate()
        {
            let body = json!({
                "kind": "access", "contact_email": email,
                "guardian": {"relation": "parent", "name": "A Parent"},
            });
            let (status, made) = rest(&app, "POST", "/me/requests", "bob", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            let request: Uuid = made["data"]["id"].as_str().unwrap().parse().unwrap();
            let mail = confirmations.contact_confirmation(&tenant, request).await.unwrap();
            assert_eq!(mail.is_some(), (1..=3).contains(&round), "me/requests lần {round}");
        }
        // Cùng địa chỉ, yêu cầu nhân sự ghi: vẫn có thư.
        let other = child(&app, 0xc41e).await;
        for _ in 0..2 {
            let request = record_for_guardian(&app, other, GUARDIAN).await;
            assert!(confirmations.contact_confirmation(&tenant, request).await.unwrap().is_some());
        }
    })
    .await
    .unwrap();
}

/// Event của cùng một yêu cầu qua link giao song song (4 lần): không bao giờ vượt hạn mức 3 thư; sau khi một lần được
/// phép, giao lại tuần tự vẫn có thư mà không tốn lượt. Yêu cầu bị từ chối vì hết lượt: giao lại vẫn không có thư.
#[tokio::test]
async fn giao_lai_song_song_khong_vuot_han_muc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let body = json!({"kind": "email", "value": "kid.two@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let kid = found["data"]["id"].as_str().unwrap().to_owned();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        let body = json!({"birth_date": born});
        rest(&app, "PUT", &format!("/subjects/{kid}/birth-date"), "dpo", Some(body)).await;
        let (_, issued) =
            rest(&app, "GET", &format!("/subjects/{kid}/request-token"), "dpo", None).await;
        let token = issued["data"]["token"].as_str().unwrap().to_owned();
        let submit = || {
            let (app, token) = (&app, token.clone());
            async move {
                let body = json!({
                    "token": token, "kind": "access", "contact_email": "busy.parent@example.com",
                    "guardian": {"relation": "parent", "name": "A Parent"},
                });
                let answer = app
                    .request(Method::POST, "/api/v1/privacy/subject-requests")
                    .json(body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
                answer.json()["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let first = submit().await;
        let ask = || confirmations.contact_confirmation(&tenant, first);
        let (a, b, c, d) = tokio::join!(ask(), ask(), ask(), ask());
        // Có thư ở ít nhất một lần; có thể cả bốn (lần tới sau khi lần đầu đã ghi dấu đếm thì không đếm nữa) — điều
        // phải giữ là số lượt ĐẾM, kiểm ở dưới.
        let allowed =
            [a, b, c, d].into_iter().filter(|mail| mail.as_ref().unwrap().is_some()).count();
        assert!(allowed >= 1, "{allowed}");
        // Đã được phép một lần: giao lại tuần tự có thư, không tốn lượt.
        assert!(ask().await.unwrap().is_some());
        // Lượt còn lại (3 − số lần đã đếm) cho yêu cầu mới; hết thì không thư, giao lại cũng không.
        let mut sent = 0;
        let mut refused = None;
        for _ in 0..3 {
            let request = submit().await;
            match confirmations.contact_confirmation(&tenant, request).await.unwrap() {
                Some(_) => sent += 1,
                None => refused = Some(request),
            }
        }
        // Bốn lần giao song song đã đếm từ 1 tới 3 lượt (dấu đếm ghi một lần cho yêu cầu đầu khi giao tuần tự): còn
        // nhiều nhất 2 lượt, và hết lượt trong 3 yêu cầu mới.
        let refused = refused.expect("hết lượt trong ngày");
        assert!(sent <= 2, "{sent}");
        for _ in 0..2 {
            assert!(confirmations.contact_confirmation(&tenant, refused).await.unwrap().is_none());
        }
    })
    .await
    .unwrap();
}

/// Đẩy cột thời gian `column` của yêu cầu `request` về `hours` giờ trước.
pub(super) async fn hours_ago(app: &TestApp, request: Uuid, column: &str, hours: i64) {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let transaction = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    transaction
        .sql(&format!("UPDATE privacy_request SET {column} = :at WHERE id = :id"))
        .bind("at", Timestamp::now() - Duration::from_hours(hours))
        .bind("id", request)
        .execute()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

pub(super) async fn outcomes(app: &TestApp) -> Vec<String> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql(
            "SELECT payload FROM privacy_events WHERE name = 'privacy.request_outcome' ORDER BY id",
        )
        .all()
        .await
        .unwrap();
    rows.into_iter()
        .map(|(text,)| {
            serde_json::from_str::<Value>(&text).unwrap()["outcome"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// Yêu cầu đóng từ 2 ngày trước, địa chỉ còn trong hạn xác nhận: job dọn không xoá; người giám hộ xác nhận ở ngày thứ 3
/// vẫn được, kết quả được báo lại, địa chỉ giữ thêm một ngày từ lúc xác nhận rồi mới bị xoá. Yêu cầu còn mở đã gia hạn:
/// xác nhận thì báo lại `extended`.
#[tokio::test]
async fn xac_nhan_muon_sau_khi_dong_va_khi_dang_gia_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let sweep = autoxide_testkit::all_tenants(app.database());
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        let kid = child(&app, 0xc41f).await;
        let late = record_for_guardian(&app, kid, GUARDIAN).await;
        let close =
            json!({"outcome": "rejected", "resolution": "Not ours.", "refusal_basis": null});
        let (status, closed) =
            rest(&app, "POST", &format!("/requests/{late}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{closed}");
        hours_ago(&app, late, "closed_at", 48).await;
        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 0);
        confirm(&app, late).await;
        assert_eq!(outcomes(&app).await, ["rejected", "rejected"]);
        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 0, "giữ một ngày");
        assert!(recipients.outcome_recipient(&tenant, late).await.unwrap().is_some());
        hours_ago(&app, late, "contact_confirmed_at", 25).await;
        assert_eq!(PrivacyService::purge_contacts(&sweep).await.unwrap(), 1);
        assert!(recipients.outcome_recipient(&tenant, late).await.unwrap().is_none());

        let open = record_for_guardian(&app, kid, "carer@example.com").await;
        let extend = json!({"days": 5, "reason": "Needs the processor."});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{open}/extend"), "dpo", Some(extend)).await;
        assert_eq!(status, StatusCode::OK);
        confirm(&app, open).await;
        assert_eq!(outcomes(&app).await, ["rejected", "rejected", "extended", "extended"]);
    })
    .await
    .unwrap();
}

/// Hai lần xác nhận cùng lúc (bấm hai lần, hai thiết bị): cả hai trả 200, kết quả chỉ được báo lại một lần.
#[tokio::test]
async fn xac_nhan_dong_thoi_chi_bao_lai_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let kid = child(&app, 0xc420).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let close = json!({"outcome": "completed", "resolution": "Done."});
        rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let mail = confirmations.contact_confirmation(&tenant, request).await.unwrap().unwrap();
        let (first, second) =
            tokio::join!(post_confirm(&app, &mail.token), post_confirm(&app, &mail.token));
        assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK), "{first:?} {second:?}");
        assert_eq!(outcomes(&app).await, ["completed", "completed"]);
    })
    .await
    .unwrap();
}

/// Token của yêu cầu ở khách này gửi tới khách khác, hay ký bằng khoá của khách khác: như token sai.
#[tokio::test]
async fn token_khach_khac_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &super::ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let one = app.tenant("one").await.unwrap();
        let two = app.tenant("two").await.unwrap();
        let consents = app.api::<dyn Subjects>().unwrap();
        let kid =
            consents.subject_id(&one, &Subject::Contact(Uuid::from_u128(0xc421))).await.unwrap();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        rest(
            &app,
            "PUT",
            &format!("/subjects/{kid}/birth-date"),
            "dpo-one",
            Some(json!({"birth_date": born})),
        )
        .await;
        let body = json!({
            "user_id": kid, "kind": "access", "channel": "paper", "contact_email": GUARDIAN,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let (status, recorded) = rest(&app, "POST", "/requests", "dpo-one", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        let request: Uuid = recorded["data"]["id"].as_str().unwrap().parse().unwrap();
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        let mail = confirmations.contact_confirmation(&one, request).await.unwrap().unwrap();
        let service = super::subject_requests::service(&app);
        let foreign = service
            .sign_contact_token(&two, request, mail.expires_at.as_unix_seconds(), GUARDIAN)
            .await
            .unwrap();
        let post = |tenant: &'static str, token: String| {
            let app = &app;
            async move {
                let answer = app
                    .request(Method::POST, "/api/v1/privacy/request-contacts/confirm")
                    .header("autoxide-tenant", tenant)
                    .json(json!({"token": token}))
                    .send()
                    .await
                    .unwrap();
                (answer.status_code(), answer.json()["code"].as_str().map(str::to_owned))
            }
        };
        let invalid = (StatusCode::BAD_REQUEST, Some("privacy.invalid_contact_token".to_owned()));
        assert_eq!(post("two", mail.token.clone()).await, invalid);
        assert_eq!(post("one", foreign).await, invalid);
        assert_eq!(post("one", mail.token.clone()).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}
