//! Hạn trả lời (SLA): tính theo giờ làm và ngày nghỉ của nút, dừng khi chờ người mua, job đánh
//! dấu quá hạn và tự đóng, hộp việc, báo cáo.

use std::sync::Arc;

use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{call, harness, service_of};
use crate::entity::ticket;

/// Chính sách: làm cả tuần 00:00–23:59 giờ UTC, không ngày nghỉ — để tính được bằng tay.
pub(super) fn always_open() -> Value {
    let hours: Vec<Value> =
        (1..=7).map(|day| json!({"day": day, "opens": "00:00", "closes": "23:59"})).collect();
    json!({
        "categories": ["order", "other"],
        "first_response_minutes": {"low": 600, "normal": 60, "high": 30, "urgent": 10},
        "resolve_minutes": {"low": 6000, "normal": 600, "high": 300, "urgent": 100},
        "business_hours": hours, "holidays": [], "auto_close_days": 2,
        "guest_tickets": false, "inbound_email": false, "auto_reply": false,
        "auto_reply_min_confidence_bp": 9000, "auto_reply_max_per_thread": 2, "auto_reply_blocked_terms": []
    })
}

pub(super) async fn set_policy(app: &TestApp, policy: Value) {
    let root = app.default_tenant().id().as_uuid();
    let (status, body) =
        call(app, "PUT", &format!("/policies/{root}"), "agent", Some(policy)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn time(value: &Value) -> Timestamp {
    value.as_str().unwrap().parse().unwrap()
}

pub(super) async fn shift(
    app: &TestApp,
    id: &str,
    column: Col<ticket::Model, Option<Timestamp>>,
    at: Timestamp,
) {
    let transaction = app.default_tenant().db().begin_write().await.unwrap();
    transaction
        .update::<ticket::Model>()
        .set(column, Some(at))
        .filter(ticket::Model::ID.eq(id.parse::<Uuid>().unwrap()))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[tokio::test]
async fn dong_ho_sla_dung_khi_cho_nguoi_mua() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Hỏi", "body": "?"});
        let (_, opened) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let data = &opened["data"];
        let id = data["id"].as_str().unwrap().to_owned();
        let created = time(&data["created_at"]);
        // Lịch nghỉ một phút mỗi đêm (23:59–24:00): hạn có thể lùi tới một phút.
        let near = |due: Timestamp, minutes: i64| {
            let gap = due.since(created) - Duration::from_mins(minutes);
            (Duration::ZERO..=Duration::from_secs(61)).contains(&gap)
        };
        assert!(near(time(&data["first_response_due_at"]), 60), "{data}");
        let resolve = time(&data["resolve_due_at"]);
        assert!(near(resolve, 600), "{data}");

        // Loại `product` không còn trong danh sách của chính sách.
        let other = json!({"category": "product", "subject": "Hỏi", "body": "?"});
        let (status, _) = call(app, "POST", "/public/tickets", "buyer", Some(other)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Nhân viên trả lời: chờ người mua, đồng hồ dừng.
        call(app, "POST", &format!("/tickets/{id}/messages"), "agent", Some(json!({"body": "Đã nhận"})))
            .await;
        // Người mua trả lời sau 2 giờ: hạn giải quyết lùi đúng 2 giờ.
        let paused_at = Timestamp::now() - Duration::from_hours(2);
        shift(app, &id, ticket::Model::SLA_PAUSED_AT, paused_at).await;
        call(app, "POST", &format!("/me/tickets/{id}/messages"), "buyer", Some(json!({"body": "Còn nữa"})))
            .await;
        let (_, got) = call(app, "GET", &format!("/tickets/{id}"), "agent", None).await;
        let moved = time(&got["data"]["resolve_due_at"]).since(resolve);
        assert!((Duration::from_mins(119)..=Duration::from_mins(122)).contains(&moved), "{moved}");

        // Khách vãng lai bị tắt bởi chính sách.
        let guest = json!({"category": "order", "subject": "x", "body": "y", "email": "g@example.com",
                           "form_token": super::form_token(app).await});
        let (status, problem) = call(app, "POST", "/public/tickets", "", Some(guest)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some("support.guest_tickets_disabled")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_trang_thai_va_uu_tien_cung_luc_giu_phut_vua_cho() {
    // Một lần sửa vừa hết chờ người mua vừa đổi ưu tiên: hạn giải quyết tính lại theo ưu tiên mới phải cộng cả số
    // phút vừa chờ (không lấy số phút cũ trước lần sửa).
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Hỏi", "body": "?"});
        let (_, opened) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let id = opened["data"]["id"].as_str().unwrap().to_owned();
        let created = time(&opened["data"]["created_at"]);
        let waiting = json!({"status": "pending_customer"});
        let (status, body) =
            call(app, "PATCH", &format!("/tickets/{id}"), "agent", Some(waiting)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        shift(app, &id, ticket::Model::SLA_PAUSED_AT, Timestamp::now() - Duration::from_hours(3))
            .await;
        let both = json!({"status": "pending_agent", "priority": "high"});
        let (status, got) =
            call(app, "PATCH", &format!("/tickets/{id}"), "agent", Some(both)).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        // Ưu tiên cao: 300 phút giải quyết + ~180 phút đã chờ (lịch nghỉ một phút mỗi đêm cho lệch vài phút).
        let due = time(&got["data"]["resolve_due_at"]).since(created);
        assert!(
            (Duration::from_mins(478)..=Duration::from_mins(484)).contains(&due),
            "{due} {got}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tu_dong_khong_ket_sau_mot_lo_phieu_chua_toi_han() {
    // Hơn một lô phiếu `solved` chưa tới hạn tự đóng đứng trước: phiếu đã tới hạn phía sau vẫn phải được đóng.
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Xong", "body": "?"});
        let (_, opened) = call(app, "POST", "/public/tickets", "buyer", Some(body.clone())).await;
        let seed = opened["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        let tenant = app.default_tenant();
        let template = tenant
            .db()
            .read_latest()
            .find::<ticket::Model>()
            .filter(ticket::Model::ID.eq(seed))
            .one()
            .await
            .unwrap()
            .unwrap();
        // Chính sách tự đóng sau 2 ngày: các phiếu này mới giải quyết 1,5 ngày.
        let recent = Timestamp::now() - Duration::from_hours(36);
        let write = tenant.db().begin_write().await.unwrap();
        for index in 0..501_i64 {
            let mut row = template.clone();
            row.id = Uuid::now_v7();
            row.number = format!("T-SEED-{index}");
            row.reference = Some(format!("seed-{index}"));
            row.status = "solved".to_owned();
            row.solved_at = Some(recent);
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        let (_, due) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let due = due["data"]["id"].as_str().unwrap().to_owned();
        call(app, "PATCH", &format!("/tickets/{due}"), "agent", Some(json!({"status": "solved"})))
            .await;
        shift(app, &due, ticket::Model::SOLVED_AT, Timestamp::now() - Duration::from_hours(24 * 3))
            .await;

        let service = service_of(app);
        assert_eq!(service.auto_close(&tenant, Timestamp::now()).await.unwrap(), 1);
        let (_, got) = call(app, "GET", &format!("/tickets/{due}"), "agent", None).await;
        assert_eq!(got["data"]["status"], "closed", "{got}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_danh_dau_qua_han_va_tu_dong_phieu() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (_, late) = call(app, "POST", "/public/tickets", "buyer", Some(body.clone())).await;
        let late = late["data"]["id"].as_str().unwrap().to_owned();
        let (_, solved) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let solved = solved["data"]["id"].as_str().unwrap().to_owned();
        shift(
            app,
            &late,
            ticket::Model::FIRST_RESPONSE_DUE_AT,
            Timestamp::now() - Duration::from_mins(1),
        )
        .await;
        call(
            app,
            "PATCH",
            &format!("/tickets/{solved}"),
            "agent",
            Some(json!({"status": "solved"})),
        )
        .await;
        shift(
            app,
            &solved,
            ticket::Model::SOLVED_AT,
            Timestamp::now() - Duration::from_hours(24 * 3),
        )
        .await;

        let service = service_of(app);
        let tenant = app.default_tenant();
        assert_eq!(service.mark_breached(&tenant, Timestamp::now()).await.unwrap(), 1);
        assert_eq!(
            service.mark_breached(&tenant, Timestamp::now()).await.unwrap(),
            0,
            "once per ticket"
        );
        assert_eq!(service.auto_close(&tenant, Timestamp::now()).await.unwrap(), 1);

        let (_, breached) = call(app, "GET", "/tickets?breached=true", "agent", None).await;
        assert_eq!(breached["data"].as_array().unwrap().len(), 1);
        let (_, got) = call(app, "GET", &format!("/tickets/{solved}"), "agent", None).await;
        assert_eq!(got["data"]["status"], "closed");

        // Hộp việc: phiếu chờ nhân viên, quá hạn thì gấp.
        let work = app.get("/api/v1/kernel/work").token("agent").send().await.unwrap();
        assert_eq!(work.status_code(), StatusCode::OK, "{}", work.text());
        let items = work.json()["data"]["items"].clone();
        let mine: Vec<&Value> = items
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["source"] == "support.tickets")
            .collect();
        assert_eq!(mine.len(), 1, "{items}");

        // Báo cáo.
        let from = (Timestamp::now() - Duration::from_hours(24)).to_rfc3339();
        let to = (Timestamp::now() + Duration::from_hours(24)).to_rfc3339();
        let uri = format!("/reports/summary?from={}&to={}", urlencode(&from), urlencode(&to));
        let (status, report) = call(app, "GET", &uri, "agent", None).await;
        assert_eq!(status, StatusCode::OK, "{report}");
        assert_eq!(report["data"]["tickets"], 2);
        assert_eq!(report["data"]["breached"], 1);
        assert_eq!(report["data"]["breach_rate_bp"], 5000);
    })
    .await
    .unwrap();
}

/// Job tự đóng đọc lô phiếu NGOÀI transaction: phiếu chấm điểm và bị xoá dữ liệu người dùng sau lúc đọc lô (hai
/// đường ghi đó không đổi `updated_at`) vẫn giữ điểm và vẫn bị xoá sau khi đóng — lệnh đóng ghi từ dòng đã khoá, không
/// từ ảnh chụp cũ.
#[tokio::test]
async fn tu_dong_khong_ghi_de_du_lieu_vua_xoa() {
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::event::{Delivered, EventHandler};
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Xong", "body": "?"});
        let (_, opened) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let id = opened["data"]["id"].as_str().unwrap().to_owned();
        call(app, "PATCH", &format!("/tickets/{id}"), "agent", Some(json!({"status": "solved"})))
            .await;
        shift(app, &id, ticket::Model::SOLVED_AT, Timestamp::now() - Duration::from_hours(24 * 3))
            .await;
        let tenant = app.default_tenant();
        let uuid = id.parse::<Uuid>().unwrap();
        let read = |tenant: autoxide_kernel::tenancy::TenantContext| async move {
            tenant
                .db()
                .read()
                .find::<ticket::Model>()
                .filter(ticket::Model::ID.eq(uuid))
                .one()
                .await
                .unwrap()
                .unwrap()
        };
        // Ảnh chụp như job vừa đọc lô.
        let seen = read(tenant.clone()).await;
        assert_eq!(seen.requester_user_id, Some(Uuid::from_u128(super::BUYER)));

        // Sau lúc đọc lô: người mua chấm điểm, rồi tài khoản bị xoá.
        let rate = format!("/me/tickets/{id}/satisfaction");
        let (status, rated) = call(app, "POST", &rate, "buyer", Some(json!({"rating": 4}))).await;
        assert_eq!(status, StatusCode::OK, "{rated}");
        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(super::BUYER)}}),
        );
        crate::privacy::DormantPrivacy.handle(&deleted).await.unwrap();

        let service = service_of(app);
        let policy = service.policy(&tenant, seen.org_id).await.unwrap().policy;
        assert!(service.close_solved(&tenant, &seen, &policy, Timestamp::now()).await.unwrap());
        let after = read(tenant.clone()).await;
        assert_eq!(after.status, "closed");
        assert_eq!(after.requester_user_id, None);
        assert_eq!(after.requester_email, None);
        assert_eq!(after.requester_name, "");
        assert_eq!(after.satisfaction, Some(4));
    })
    .await
    .unwrap();
}

fn urlencode(raw: &str) -> String {
    raw.replace('+', "%2B").replace(':', "%3A")
}

/// Cây tổ chức giả: mọi nút đặt múi giờ Việt Nam.
struct VietnamTime;

#[autoxide_kernel::async_trait]
impl autoxide_organizations::api::OrgDirectory for VietnamTime {
    async fn unit(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
    ) -> Result<Option<autoxide_organizations::api::Unit>, autoxide_kernel::error::Error> {
        Ok(None)
    }
    async fn root(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
    ) -> Result<autoxide_organizations::api::Unit, autoxide_kernel::error::Error> {
        Err(autoxide_kernel::error::Error::internal("not used"))
    }
    async fn ancestors(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
    ) -> Result<Vec<autoxide_organizations::api::Unit>, autoxide_kernel::error::Error> {
        Ok(Vec::new())
    }
    async fn is_within(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
        _: autoxide_kernel::tenancy::OrgId,
    ) -> Result<bool, autoxide_kernel::error::Error> {
        Ok(true)
    }
    async fn setting(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        id: autoxide_kernel::tenancy::OrgId,
        key: &str,
    ) -> Result<Option<autoxide_organizations::api::EffectiveSetting>, autoxide_kernel::error::Error>
    {
        Ok(Some(autoxide_organizations::api::EffectiveSetting::new(
            key,
            Some(json!("Asia/Ho_Chi_Minh")),
            Some(id),
            false,
        )))
    }
}

#[tokio::test]
async fn chua_co_organizations_thi_gio_lam_tinh_theo_utc() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        let root = app.default_tenant().id().as_uuid();
        let (_, policy) = call(app, "GET", &format!("/policies/{root}"), "agent", None).await;
        assert_eq!(policy["data"]["timezone"], "UTC", "{policy}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gio_lam_tinh_theo_mui_gio_cua_nut() {
    TestDatabase::run(async |test| {
        // Múi giờ của nút là cài đặt `organizations.timezone`, đọc qua `OrgDirectory`.
        let harness = super::harness_with(test, |builder| {
            builder.provide::<dyn autoxide_organizations::api::OrgDirectory>(Arc::new(VietnamTime))
        })
        .await;
        let app = &harness.app;
        let root = app.default_tenant().id().as_uuid();
        let (_, policy) = call(app, "GET", &format!("/policies/{root}"), "agent", None).await;
        assert_eq!(policy["data"]["timezone"], "Asia/Ho_Chi_Minh", "{policy}");

        // Giờ làm mặc định 08:00–17:00 (thứ Hai–Sáu) là giờ Việt Nam: tính trực tiếp trên chính sách đang hiệu lực.
        let effective = service_of(app).policy(&app.default_tenant(), root).await.unwrap();
        let calendar = effective.policy.calendar().unwrap();
        // Thứ Sáu 2026-11-20 09:00 (+07) cộng 2 giờ làm = 11:00 (+07).
        let start: Timestamp = "2026-11-20T09:00:00+07:00".parse().unwrap();
        assert_eq!(
            calendar.add(start, 120).unwrap(),
            "2026-11-20T11:00:00+07:00".parse::<Timestamp>().unwrap()
        );
    })
    .await
    .unwrap();
}

#[derive(Debug, serde::Serialize)]
struct AutoCloseNow {}

impl autoxide_kernel::job::Job for AutoCloseNow {
    const KIND: &'static str = crate::sla::AUTO_CLOSE;
}

#[tokio::test]
async fn job_hang_gio_don_nonce_het_han() {
    // Nonce của token form (khách vãng lai mở phiếu) hết hạn phải được dọn, như mọi module nhận bài công khai —
    // không thì bảng lớn mãi.
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        let tenant = autoxide_kernel::db::TenantKey::new(app.default_tenant().id());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for (hash, at) in [
            ("a".repeat(64), Timestamp::now() - Duration::from_hours(1)),
            ("b".repeat(64), Timestamp::now() + Duration::from_hours(1)),
        ] {
            write
                .sql(
                    "INSERT INTO support_antispam_nonces (tenant_id, nonce_hash, result, expires_at) \
                     VALUES (:tenant_id, :hash, NULL, :at)",
                )
                .bind("tenant_id", tenant)
                .bind("hash", hash)
                .bind("at", at)
                .execute()
                .await
                .unwrap();
        }
        autoxide_kernel::job::JobQueue::new("support")
            .enqueue_database(&write, &AutoCloseNow {}, autoxide_kernel::job::EnqueueOptions::default())
            .await
            .unwrap();
        write.commit().await.unwrap();
        app.modules().worker(4).unwrap().blocked_delay(std::time::Duration::ZERO).run_once().await.unwrap();
        let left: Vec<(String,)> = autoxide_testkit::all_tenants(app.database())
            .read()
            .sql("SELECT nonce_hash FROM support_antispam_nonces")
            .all()
            .await
            .unwrap();
        assert_eq!(left, [("b".repeat(64),)]);
    })
    .await
    .unwrap();
}
