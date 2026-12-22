//! Khách chỉ đọc (người vận hành đặt, hay gói ở mức chỉ đọc): chủ thể vẫn rút đồng ý và gửi yêu cầu về dữ liệu của mình
//! được; CHO đồng ý và việc của nhân sự thì bị chặn như thường — trên database gate đang chọn.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::unstable::entitlement::{
    Entitlements, Limit, TenantAccess, TenantEntitlements,
};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::{ADA, ALL, DPO, events, purpose, rest};
use crate::api::{Subject, SubjectConsents};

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

async fn check(by_plan: bool) {
    TestDatabase::run(async |test| {
        let plan = Arc::new(Plan::default());
        let entitlements: Arc<dyn Entitlements> = plan.clone();
        let app = TestApp::builder(test)
            .tenant("acme")
            .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.read"])
            .user_in("acme", "ada", ADA, &[])
            .user_in("acme", "dpo", DPO, &ALL)
            .provide::<dyn Entitlements>(entitlements)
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

        if by_plan {
            plan.0.store(true, Ordering::SeqCst);
        } else {
            let path = format!("/api/v1/kernel/tenants/{}", tenant.id());
            let body = json!({"read_only": true});
            let answer = app.patch(&path).token("platform").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }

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
        let ask = json!({"token": request, "kind": "delete"});
        let (status, body) = public(&app, "/subject-requests", ask).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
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
        // Việc của nhân sự: vẫn chặn.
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
