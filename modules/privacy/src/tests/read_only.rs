//! Khách chỉ đọc (người vận hành đặt, hay gói ở mức chỉ đọc): chủ thể vẫn rút đồng ý và gửi yêu cầu về dữ liệu của mình
//! được, nhân sự ghi thay, xử lý, đóng yêu cầu và xoá dữ liệu được; CHO đồng ý và việc khác thì bị chặn như thường —
//! trên database gate đang chọn.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{
    Actor, Delivered, Event, EventHandler, EventInfo, Outbox, Subscription,
};
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::accounts::ACCESS_REVOKED;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::breaches::breach;
use super::{ADA, ALL, DPO, events, purpose, rest};
use crate::api::{Consents, ContactConfirmations, Subject, SubjectConsents};

const EMAIL: &str = "walk.in@example.com";

/// Gói có module `privacy`; `locked` → thuê bao chỉ đọc.
#[derive(Default)]
struct Plan(AtomicBool);

#[autoxide_kernel::async_trait]
impl Entitlements for Plan {
    async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
        let mut plan = TenantEntitlements::default().enable_module("privacy");
        if self.0.load(Ordering::SeqCst) {
            plan.access = TenantAccess::ReadOnly;
        }
        Ok(Arc::new(plan))
    }

    async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

/// Gửi không đăng nhập, nêu khách bằng header.
async fn public(app: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    let request = app.post(&format!("/api/v1/privacy{path}")).header("autoxide-tenant", "acme");
    let answer = request.json(body).send().await.unwrap();
    let body = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code(), body)
}

#[derive(serde::Serialize)]
struct Revoked {
    after: Value,
}

impl Event for Revoked {
    const NAME: &'static str = ACCESS_REVOKED;
}

/// Phát `auth.access_revoked` như module tài khoản.
struct Accounts(Arc<Mutex<Option<Outbox>>>);

impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
            .always_enabled()
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_create_events",
                    |plan| helper_tables(plan, "auth", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "auth", &[HelperTable::Events]),
                )]
            })
            // Mô tả chép một câu đã có bản dịch: module giả không cần câu riêng.
            .events([EventInfo::new(ACCESS_REVOKED, "A data subject request was received.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(context.kernel()?);
        Ok(())
    }
}

/// Module giữ dữ liệu về liên hệ, gói của khách không có nó: vẫn phải nghe tin chủ thể bị xoá.
struct Contacts(Arc<AtomicBool>);

struct Heard(Arc<AtomicBool>);

#[autoxide_kernel::async_trait]
impl EventHandler for Heard {
    async fn handle(&self, _: &Delivered) -> Result<(), Error> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

impl Module for Contacts {
    fn manifest(&self) -> Manifest {
        Manifest::new("contacts", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let heard = Arc::new(Heard(self.0.clone()));
        context.subscribe(Subscription::new(autoxide_kernel::privacy::SUBJECT_ERASED, heard))
    }
}

/// Sổ sự cố ghi được qua REST và MCP; tool ghi khác của module thì không.
async fn breach_register(app: &TestApp) {
    let (status, body) = rest(app, "POST", "/breaches", "dpo", Some(breach(false))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let path = format!("/breaches/{}", body["data"]["id"].as_str().unwrap());
    let changes = json!({"status": "contained"});
    let (status, body) = rest(app, "PATCH", &path, "dpo", Some(changes)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let told = json!({"target": "authority", "reference": "R-1"});
    let path = format!("{path}/notifications");
    let (status, body) = rest(app, "POST", &path, "dpo", Some(told)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let dpo = app.mcp("dpo").await.unwrap();
    let call = async |name: &str, input: Value| {
        let answer = dpo.call_tool(tool(&format!("privacy.{name}"), input)).await.unwrap();
        answer.structured_content.unwrap()
    };
    let made = call("record_breach", breach(false)).await;
    let id = made["data"]["id"].as_str().unwrap().to_owned();
    let changed = call("update_breach", json!({"id": id, "status": "contained"})).await;
    assert_eq!(changed["data"]["status"], "contained", "{changed}");
    let told = json!({"id": id, "target": "authority", "reference": "R-2"});
    let told = call("record_breach_notification", told).await;
    assert!(told["data"]["authority_notified_at"].is_string(), "{told}");
    let refused = json!({"id": Uuid::now_v7(), "outcome": "completed", "resolution": "Done."});
    assert_eq!(call("close_request", refused).await["code"], "tenant_read_only");
    dpo.cancel().await.unwrap();
}

async fn check(by_plan: bool) {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        let outbox = Arc::new(Mutex::new(None));
        let told = Arc::new(AtomicBool::new(false));
        // Đủ mọi quyền nhưng chỉ ở một nhánh, không ở gốc của khách.
        let grants = ALL.map(|name| {
            (name.to_owned(), Grant::new(OrgId::from_uuid(Uuid::now_v7()), Scope::Subtree))
        });
        let branch = Principal::with_grants(Uuid::from_u128(0xb4a), grants);
        let entitlements: Arc<dyn Entitlements> = plan.clone();
        let app = TestApp::builder(test)
            .tenant("acme")
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .user_in("acme", "ada", ADA, &[])
            .user_in("acme", "dpo", DPO, &ALL)
            .principal_in("acme", "branch", branch)
            .provide::<dyn Entitlements>(entitlements)
            .module(Accounts(outbox.clone()))
            .module(Contacts(told.clone()))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("acme").await.unwrap();
        let created = purpose(&app, "newsletter").await;
        let own = format!("/me/consents/{}", created["id"].as_str().unwrap());
        let grant = json!({"granted": true, "notice_version": 1, "channel": "web"});
        let (status, state) = rest(&app, "PUT", &own, "ada", Some(grant.clone())).await;
        assert_eq!(status, StatusCode::OK, "{state}");
        let consents = app.api::<dyn SubjectConsents>().unwrap();
        let guest = Subject::Email(EMAIL.to_owned());
        let body = json!({"kind": "email", "value": EMAIL});
        let (status, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        let id = found["data"]["id"].as_str().unwrap().to_owned();
        let withdrawal = consents.withdrawal_token(&tenant, &guest, "newsletter").await.unwrap();
        let path = format!("/subjects/{id}/request-token");
        let (_, request) = rest(&app, "GET", &path, "dpo", None).await;
        let request = request["data"]["token"].as_str().unwrap().to_owned();

        // Người giám hộ của một trẻ không tài khoản, địa chỉ chưa xác nhận.
        let kid = Subject::Contact(Uuid::from_u128(0xc41a));
        let kid = consents.subject_id(&tenant, &kid).await.unwrap();
        let born = (Timestamp::now() - Duration::from_hours(24 * 365 * 5)).format("%Y-%m-%d");
        let path = format!("/subjects/{kid}/birth-date");
        let (status, body) =
            rest(&app, "PUT", &path, "dpo", Some(json!({"birth_date": born}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let body = json!({
            "user_id": kid, "kind": "access", "channel": "paper", "contact_email": EMAIL,
            "guardian": {"relation": "parent", "name": "A Parent"},
        });
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let guarded: Uuid = body["data"]["id"].as_str().unwrap().parse().unwrap();
        let mails = app.api::<dyn ContactConfirmations>().unwrap();
        let contact = mails.contact_confirmation(&tenant, guarded).await.unwrap().unwrap().token;

        if by_plan {
            plan.0.store(true, Ordering::SeqCst);
        } else {
            let path = format!("/api/v1/kernel/tenants/{}", tenant.id());
            let body = json!({"read_only": true});
            let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }

        // Tài khoản bị khoá vì người lạ có thể đã giữ: đồng ý ghi trước đó vẫn bị vô hiệu.
        let users = app.api::<dyn Consents>().unwrap();
        let ada = Uuid::from_u128(ADA);
        assert!(users.has_consent(&tenant, ada, "newsletter").await.unwrap());
        let sender = outbox.lock().unwrap().clone().unwrap();
        let transaction = tenant.db().begin_write().await.unwrap();
        let event = Revoked { after: json!({"user_id": ada, "reason": "locked_out"}) };
        sender.record(&transaction, &tenant, Actor::system(), None, &event).await.unwrap();
        transaction.commit().await.unwrap();
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        assert!(!users.has_consent(&tenant, ada, "newsletter").await.unwrap());

        // Rút đồng ý được, cho đồng ý thì không — cùng một route.
        let read_only = (StatusCode::FORBIDDEN, Some("tenant_read_only"));
        let (status, refused) = rest(&app, "PUT", &own, "ada", Some(grant)).await;
        assert_eq!((status, refused["code"].as_str()), read_only);
        let refuse = json!({"granted": false, "notice_version": 1, "channel": "web"});
        let (status, state) = rest(&app, "PUT", &own, "ada", Some(refuse)).await;
        assert_eq!((status, &state["data"]["granted"]), (StatusCode::OK, &json!(false)), "{state}");
        let (status, body) = public(&app, "/withdrawals", json!({"token": withdrawal})).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Yêu cầu về dữ liệu của mình: người có tài khoản, người chỉ có link, người xin link qua email.
        let ask = json!({"kind": "delete"});
        let (status, body) = rest(&app, "POST", "/me/requests", "ada", Some(ask)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let asked = body["data"]["id"].as_str().unwrap().to_owned();
        let ask = json!({"token": request, "kind": "delete"});
        let (status, body) = public(&app, "/subject-requests", ask).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) =
            public(&app, "/subject-requests/status", json!({"token": request})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            public(&app, "/request-contacts/confirm", json!({"token": contact})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = public(&app, "/subject-requests/links", json!({"email": EMAIL})).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        while app.run_jobs().await.unwrap() > 0 {}
        let names = events(tenant.database()).await;
        assert!(names.iter().any(|name| name == "privacy.request_link_requested"), "{names:?}");

        // Token bịa vẫn bị từ chối bằng lỗi của nó, không lộ khách đang chỉ đọc.
        let (status, body) = public(&app, "/withdrawals", json!({"token": "made-up"})).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("privacy.invalid_withdrawal_token"))
        );
        // Nhân sự: ghi thay lời rút (không ghi thay lời cho), đóng yêu cầu, xoá chủ thể.
        let purpose_id = created["id"].as_str().unwrap();
        for path in [
            format!("/users/{ada}/consents/{purpose_id}"),
            format!("/subjects/{id}/consents/{purpose_id}"),
        ] {
            let answer =
                |granted: bool| json!({"granted": granted, "notice_version": 1, "channel": "call"});
            let (status, refused) = rest(&app, "PUT", &path, "dpo", Some(answer(true))).await;
            assert_eq!((status, refused["code"].as_str()), read_only, "{path}");
            let (_, refused) = rest(&app, "PUT", &path, "branch", Some(answer(true))).await;
            assert_eq!(refused["code"], "org_out_of_scope", "{path}");
            let (status, body) = rest(&app, "PUT", &path, "dpo", Some(answer(false))).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
        }
        let body = json!({"user_id": ada, "kind": "access", "channel": "paper"});
        let (status, body) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let access = body["data"]["id"].as_str().unwrap().to_owned();
        let body = json!({"kind": "email", "value": EMAIL});
        let (status, body) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let path = format!("/requests/{asked}");
        let (status, body) =
            rest(&app, "PATCH", &path, "dpo", Some(json!({"responded": true}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let extend = json!({"days": 1, "reason": "Another system holds a copy."});
        let close = json!({"outcome": "completed", "resolution": "Deleted."});
        for (path, body) in [
            (format!("{path}/extend"), Some(extend)),
            (format!("{path}/close"), Some(close)),
            (format!("/requests/{access}/export"), None),
        ] {
            let (status, body) = rest(&app, "POST", &path, "dpo", body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
        }
        // Địa chỉ đã xác nhận bằng link ở trên: nhân sự xác nhận lại vẫn tới được handler.
        let path = format!("/requests/{guarded}/contact/confirm");
        let reason = json!({"reason": "Came in person."});
        let (_, body) = rest(&app, "POST", &path, "dpo", Some(reason)).await;
        assert_ne!(body["code"], "tenant_read_only", "{body}");
        let (status, body) = rest(&app, "DELETE", &format!("/subjects/{id}"), "dpo", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        app.modules().dispatcher().unwrap().run_once().await.unwrap();
        assert!(told.load(Ordering::SeqCst), "module ngoài gói cũng nhận tin chủ thể bị xoá");
        breach_register(&app).await;
        // Dấu không thay cho permission.
        let path = format!("/subjects/{}", Uuid::now_v7());
        let (status, body) = rest(&app, "DELETE", &path, "ada", None).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );

        // Việc khác của module: vẫn chặn.
        let body = json!({"key": "other", "name": "x", "notice": "y"});
        let (status, refused) = rest(&app, "POST", "/purposes", "dpo", Some(body)).await;
        assert_eq!((status, refused["code"].as_str()), read_only);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguoi_van_hanh_dat_chi_doc_van_rut_dong_y_duoc() {
    check(false).await;
}

#[tokio::test]
async fn goi_chi_doc_van_rut_dong_y_duoc() {
    check(true).await;
}
