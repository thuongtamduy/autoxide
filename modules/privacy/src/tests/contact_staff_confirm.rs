//! Nhân sự xác nhận thay địa chỉ nhận tin của yêu cầu (`POST /privacy/requests/{id}/contact/confirm`, tool
//! `confirm_privacy_request_contact`), trên database gate chọn: API cho thấy trạng thái địa chỉ, không bao giờ lộ địa
//! chỉ; xác nhận thay cần lý do và `privacy.requests.manage` ở gốc; sau đó như chủ nhân tự xác nhận (kết quả đã lỡ được
//! báo lại); AI agent cần người duyệt; ai / vì sao bị xoá cùng địa chỉ.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::contact_confirm::{GUARDIAN, child, hours_ago, outcomes, record_for_guardian};
use super::{ALL, DPO, app, rest};
use crate::api::{ContactConfirmations, OutcomeRecipients};
use crate::entity::Request;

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

/// Payload các event `privacy.request_updated` đã ghi.
async fn updated_payloads(app: &TestApp) -> Vec<String> {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let rows: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
        .read()
        .sql(
            "SELECT payload FROM privacy_events WHERE name = 'privacy.request_updated' ORDER BY id",
        )
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|(payload,)| payload).collect()
}

/// Trạng thái địa chỉ hiện trong yêu cầu (không địa chỉ); thiếu quyền / chỉ ở nhánh / lý do rỗng bị từ chối; yêu cầu đã
/// đóng: xác nhận thay thì kết quả được báo lại một lần, có người nhận, không còn thư xác nhận; gọi lại trả như cũ;
/// event ghi trạng thái và người xác nhận, không lý do; yêu cầu không địa chỉ, không có, quá hạn: lỗi rõ; xoá chủ thể xoá
/// cả ai / vì sao.
#[tokio::test]
async fn nhan_su_xac_nhan_thay_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let kid = child(&app, 0xc430).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let (status, got) = rest(&app, "GET", &format!("/requests/{request}"), "dpo", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got["data"]["contact_status"], "pending");
        assert!(got["data"]["contact_confirm_by"].is_string());
        assert!(got["data"]["contact_confirmed_at"].is_null());
        assert!(!got.to_string().contains(GUARDIAN), "địa chỉ lọt ra API");

        let close = json!({"outcome": "completed", "resolution": "Sent the copy by post."});
        let (status, _) =
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(outcomes(&app).await, ["completed"]);

        let uri = format!("/requests/{request}/contact/confirm");
        let reason = json!({"reason": "The mother came in person with her ID card."});
        for who in ["bob", "branch"] {
            let (status, refused) = rest(&app, "POST", &uri, who, Some(reason.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {refused}");
        }
        let (status, refused) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"reason": "  "}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(row(&app, request).await.contact_confirmed_at, None);

        let (status, confirmed) = rest(&app, "POST", &uri, "dpo", Some(reason.clone())).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        let data = &confirmed["data"];
        assert_eq!(data["contact_status"], "confirmed");
        assert!(data["contact_confirm_by"].is_null());
        assert_eq!(data["contact_confirmed_by"], Uuid::from_u128(DPO).to_string());
        assert_eq!(data["contact_confirm_reason"], "The mother came in person with her ID card.");
        assert!(!confirmed.to_string().contains(GUARDIAN));
        // Như chủ nhân tự xác nhận: kết quả đã lỡ báo lại, có người nhận, không thư xác nhận nữa.
        assert_eq!(outcomes(&app).await, ["completed", "completed"]);
        let recipients = app.api::<dyn OutcomeRecipients>().unwrap();
        let recipient = recipients.outcome_recipient(&tenant, request).await.unwrap().unwrap();
        assert_eq!(recipient.email, GUARDIAN);
        let confirmations = app.api::<dyn ContactConfirmations>().unwrap();
        assert!(confirmations.contact_confirmation(&tenant, request).await.unwrap().is_none());
        let payload = updated_payloads(&app).await.pop().unwrap();
        let change: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(change["before"]["contact_status"], "pending", "{change}");
        assert_eq!(change["after"]["contact_status"], "confirmed");
        assert!(change["after"].get("contact_confirmed_by").is_none(), "{change}");
        assert!(!payload.contains(GUARDIAN) && !payload.contains("ID card"), "{payload}");

        // Gọi lại: trả như cũ, không báo lại lần nữa.
        let (status, again) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"reason": "Again."}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["data"]["contact_confirmed_at"], data["contact_confirmed_at"]);
        assert_eq!(again["data"]["contact_confirm_reason"], data["contact_confirm_reason"]);
        assert_eq!(outcomes(&app).await.len(), 2);

        // Không có địa chỉ (người dùng tự gửi), không có yêu cầu, quá hạn xác nhận.
        let (_, own) =
            rest(&app, "POST", "/me/requests", "ada", Some(json!({"kind": "access"}))).await;
        assert!(own["data"]["contact_status"].is_null(), "{own}");
        let own = own["data"]["id"].as_str().unwrap();
        let (status, missing) = rest(
            &app,
            "POST",
            &format!("/requests/{own}/contact/confirm"),
            "dpo",
            Some(reason.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(missing["code"], "privacy.request_contact_missing");
        let nobody = Uuid::now_v7();
        let (status, absent) = rest(
            &app,
            "POST",
            &format!("/requests/{nobody}/contact/confirm"),
            "dpo",
            Some(reason.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(absent["code"], "privacy.request_not_found");
        let late = record_for_guardian(&app, kid, "late.parent@example.com").await;
        hours_ago(&app, late, "contact_confirm_by", 1).await;
        let (status, expired) = rest(
            &app,
            "POST",
            &format!("/requests/{late}/contact/confirm"),
            "dpo",
            Some(reason.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(expired["code"], "privacy.request_contact_missing");

        // Xoá chủ thể: địa chỉ, người và lý do xác nhận đi cùng; xác nhận thay không còn gì để xác nhận.
        let (status, _) = super::erase_subject(&app, "dpo", &kid).await;
        assert!(status.is_success(), "{status}");
        // Event của lần xoá không nói địa chỉ còn giữ.
        let payload = updated_payloads(&app).await.pop().unwrap();
        let change: Value = serde_json::from_str(&payload).unwrap();
        assert!(change["after"]["contact_status"].is_null(), "{change}");
        let gone = row(&app, request).await;
        assert_eq!(gone.contact_email, None);
        assert_eq!((gone.contact_confirmed_at, gone.contact_confirmed_by), (None, None));
        assert_eq!(gone.contact_confirm_reason, None);
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(reason)).await;
        assert_eq!(status, StatusCode::CONFLICT);
    })
    .await
    .unwrap();
}

/// Địa chỉ chủ nhân tự xác nhận: `confirmed`, không người / lý do; xác nhận thay sau đó trả như cũ. Địa chỉ của chính
/// chủ thể trong sổ: `on_record`.
#[tokio::test]
async fn trang_thai_dia_chi_tu_xac_nhan_va_trong_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kid = child(&app, 0xc431).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        super::contact_confirm::confirm(&app, request).await;
        let uri = format!("/requests/{request}/contact/confirm");
        let (status, got) =
            rest(&app, "POST", &uri, "dpo", Some(json!({"reason": "Checked."}))).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(got["data"]["contact_status"], "confirmed");
        assert!(got["data"]["contact_confirmed_by"].is_null());
        assert!(got["data"]["contact_confirm_reason"].is_null());

        let body = json!({"kind": "email", "value": "own.mail@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let subject = found["data"]["id"].as_str().unwrap();
        let body = json!({
            "user_id": subject, "kind": "access", "channel": "email",
            "contact_email": "own.mail@example.com",
        });
        let (status, recorded) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        assert_eq!(recorded["data"]["contact_status"], "on_record");
    })
    .await
    .unwrap();
}

/// Tool MCP gọi cùng service: nhân sự xác nhận được; AI agent bị từ chối `approval_required` (REST: 202 chờ duyệt),
/// địa chỉ vẫn chờ xác nhận.
#[tokio::test]
async fn tool_mcp_xac_nhan_thay_dia_chi() {
    TestDatabase::run(async |test| {
        let robot = Principal::new(Uuid::from_u128(0x70b1), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0x71))
            .with_actor_kind(ActorKind::Agent);
        let app = TestApp::builder(test)
            .user("dpo", DPO, &ALL)
            .principal("robot", robot)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let first = child(&app, 0xc432).await;
        let request = record_for_guardian(&app, first, GUARDIAN).await;
        let agent = app.mcp("robot").await.unwrap();
        let input = json!({"id": request, "reason": "Called the parent back."});
        let name = "privacy.confirm_privacy_request_contact";
        let refused = agent.call_tool(tool(name, input.clone())).await.unwrap();
        let refused = refused.structured_content.unwrap();
        assert_eq!(refused["code"], "approval_required", "{refused}");
        let (_, read) = rest(&app, "GET", &format!("/requests/{request}"), "dpo", None).await;
        let answer = app
            .post(&format!("/api/v1/privacy/requests/{request}/contact/confirm"))
            .token("robot")
            .header("If-Match", &format!("\"{}\"", read["data"]["version"].as_str().unwrap()))
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .json(json!({"reason": "Called the parent back."}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED);
        assert!(row(&app, request).await.contact_confirm_by.is_some(), "chưa duyệt thì chưa đổi");
        agent.cancel().await.unwrap();

        let staff = app.mcp("dpo").await.unwrap();
        let done = staff.call_tool(tool(name, input)).await.unwrap().structured_content.unwrap();
        assert_eq!(done["data"]["contact_status"], "confirmed", "{done}");
        assert_eq!(done["data"]["contact_confirmed_by"], Uuid::from_u128(DPO).to_string());
        assert!(!done.to_string().contains(GUARDIAN));
        let saved = row(&app, request).await;
        assert_eq!(saved.contact_confirm_reason.as_deref(), Some("Called the parent back."));
        staff.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Job dọn xoá địa chỉ đã được nhân sự xác nhận thay khi yêu cầu đóng quá một ngày: xoá cả người và lý do xác nhận.
#[tokio::test]
async fn job_don_xoa_nguoi_va_ly_do_xac_nhan_thay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let sweep = autoxide_testkit::all_tenants(app.database());
        let kid = child(&app, 0xc433).await;
        let request = record_for_guardian(&app, kid, GUARDIAN).await;
        let reason = json!({"reason": "Came in person."});
        let uri = format!("/requests/{request}/contact/confirm");
        let (status, _) = rest(&app, "POST", &uri, "dpo", Some(reason)).await;
        assert_eq!(status, StatusCode::OK);
        let close = json!({"outcome": "completed", "resolution": "Done."});
        rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
        assert_eq!(crate::service::PrivacyService::purge_contacts(&sweep).await.unwrap(), 0);
        hours_ago(&app, request, "closed_at", 25).await;
        hours_ago(&app, request, "contact_confirmed_at", 25).await;
        assert_eq!(crate::service::PrivacyService::purge_contacts(&sweep).await.unwrap(), 1);
        let gone = row(&app, request).await;
        assert_eq!((gone.contact_email, gone.contact_confirm_by), (None, None));
        assert_eq!((gone.contact_confirmed_at, gone.contact_confirmed_by), (None, None));
        assert_eq!((gone.contact_confirm_reason, gone.contact_counted_at), (None, None));
    })
    .await
    .unwrap();
}

/// Chính chủ thể (`/me/requests`, tool `get_my_request` / `list_my_requests`) thấy địa chỉ đã xác nhận, nhưng không
/// thấy nhân sự nào xác nhận thay và lý do; nhân sự thì thấy.
#[tokio::test]
async fn chu_the_khong_thay_nguoi_va_ly_do_xac_nhan_thay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let born = (autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(24 * 365 * 5))
        .format("%Y-%m-%d");
        let (status, _) =
            rest(&app, "PUT", "/me/birth-date", "bob", Some(json!({"birth_date": born}))).await;
        assert_eq!(status, StatusCode::OK);
        let body = json!({
            "kind": "access", "contact_email": GUARDIAN,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let (status, made) = rest(&app, "POST", "/me/requests", "bob", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        assert_eq!(made["data"]["contact_status"], "pending");
        let request = made["data"]["id"].as_str().unwrap().to_owned();
        let reason = json!({"reason": "The mother came in person with her ID card."});
        let uri = format!("/requests/{request}/contact/confirm");
        let (status, staff) = rest(&app, "POST", &uri, "dpo", Some(reason)).await;
        assert_eq!(status, StatusCode::OK, "{staff}");
        let (_, staff) = rest(&app, "GET", &format!("/requests/{request}"), "dpo", None).await;
        assert_eq!(staff["data"]["contact_confirmed_by"], Uuid::from_u128(DPO).to_string());
        assert!(staff["data"]["contact_confirm_reason"].is_string());

        let hidden = |data: &Value| {
            assert_eq!(data["contact_status"], "confirmed", "{data}");
            assert!(data["contact_confirmed_at"].is_string(), "{data}");
            assert!(data["contact_confirmed_by"].is_null(), "{data}");
            assert!(data["contact_confirm_reason"].is_null(), "{data}");
        };
        let (_, own) = rest(&app, "GET", &format!("/me/requests/{request}"), "bob", None).await;
        hidden(&own["data"]);
        let (_, list) = rest(&app, "GET", "/me/requests", "bob", None).await;
        hidden(&list["data"][0]);
        let client = app.mcp("bob").await.unwrap();
        let got = client
            .call_tool(tool("privacy.get_my_request", json!({"id": request})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        hidden(&got["data"]);
        let listed = client
            .call_tool(tool("privacy.list_my_requests", json!({})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        hidden(&listed["data"][0]);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhân sự khách A xác nhận thay yêu cầu của khách B (chung database): 404 như không có, qua REST và MCP; dòng của B
/// không đổi.
#[tokio::test]
async fn xac_nhan_thay_cach_ly_giua_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "dpo-one", 0xd1, &ALL)
            .user_in("two", "dpo-two", 0xd2, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let one = app.tenant("one").await.unwrap();
        let consents = app.api::<dyn crate::api::Subjects>().unwrap();
        let subject = autoxide_kernel::privacy::Subject::Contact(Uuid::from_u128(0xc434));
        let kid = consents.subject_id(&one, &subject).await.unwrap();
        let born = (autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(24 * 365 * 5))
        .format("%Y-%m-%d");
        let uri = format!("/subjects/{kid}/birth-date");
        rest(&app, "PUT", &uri, "dpo-one", Some(json!({"birth_date": born}))).await;
        let body = json!({
            "user_id": kid, "kind": "access", "channel": "paper", "contact_email": GUARDIAN,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let (status, recorded) = rest(&app, "POST", "/requests", "dpo-one", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{recorded}");
        let request: Uuid = recorded["data"]["id"].as_str().unwrap().parse().unwrap();
        let before = row(&app, request).await;

        let uri = format!("/requests/{request}/contact/confirm");
        let reason = json!({"reason": "Came in person."});
        let (status, refused) = rest(&app, "POST", &uri, "dpo-two", Some(reason)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
        assert_eq!(refused["code"], "privacy.request_not_found");
        let two = app.mcp("dpo-two").await.unwrap();
        let input = json!({"id": request, "reason": "Came in person."});
        let refused = two
            .call_tool(tool("privacy.confirm_privacy_request_contact", input))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(refused["code"], "privacy.request_not_found", "{refused}");
        two.cancel().await.unwrap();
        assert_eq!(row(&app, request).await, before, "dòng của khách kia bị đổi");
        assert!(before.contact_confirm_by.is_some());
    })
    .await
    .unwrap();
}
