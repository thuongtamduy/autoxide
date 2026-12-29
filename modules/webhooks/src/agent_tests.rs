//! Lệnh cần người duyệt khi agent gọi, trên endpoint thuộc một đơn vị. Chạy trên SQLite và Postgres.

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

/// Agent rộng quyền hơn SAU lúc xin: lệnh chạy với phần đã có lúc xin, nên câu trả lời bảo xin lại chứ không nói bản ghi không
/// có; chính agent không tới bản ghi thì vẫn là 404.
#[tokio::test]
async fn agent_chi_toi_endpoint_sau_luc_xin() {
    TestDatabase::run(async |test| {
        let at = |user: u128, org: OrgId, scope: Scope| {
            let grants = ["webhooks.manage"].map(|name| (name.to_owned(), Grant::new(org, scope)));
            Principal::with_grants(Uuid::from_u128(user), grants)
        };
        let robot = |org: OrgId, scope: Scope| {
            at(9, org, scope).via_api_key(Uuid::from_u128(10)).with_actor_kind(ActorKind::Agent)
        };
        let root = root_of(DEFAULT_TENANT);
        let [a, b] = [71, 72].map(|id| OrgId::from_uuid(Uuid::from_u128(id)));
        let app = TestApp::builder(test)
            .principal("boss", at(1, root, Scope::Tenant))
            .principal("robot", robot(a, Scope::Subtree))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        for unit in [a, b] {
            OrgTree::insert(&write, DEFAULT_TENANT, unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let send = async |who: &str,
                          method: Method,
                          path: &str,
                          approval: Option<&str>,
                          body: Option<Value>| {
            let reads = app.get(path).token("boss").send().await.unwrap();
            let mut request = app.request(method, path).token(who);
            // Lệnh trên bản ghi có phiên bản thì phải nêu bản đã đọc.
            if !reads.header("etag").is_empty() {
                request = request.header("if-match", reads.header("etag"));
            }
            if let Some(approval) = approval {
                request = request.header("autoxide-approval", approval);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let answer = request.send().await.unwrap();
            let body = serde_json::from_str::<Value>(&answer.text()).unwrap_or_default();
            (answer.status_code(), body)
        };
        let hook =
            json!({"url": "https://example.com/hook", "events": ["webhooks.test_sent"], "org_id": b.as_uuid()});
        let (status, made) = send("boss", Method::POST, "/api/v1/webhooks", None, Some(hook)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let path = format!("/api/v1/webhooks/{}", made["data"]["id"].as_str().unwrap());
        for (after, code) in [
            (robot(a, Scope::Subtree), "webhooks.endpoint_not_found"),
            (robot(root, Scope::Tenant), "kernel.approval_too_narrow"),
            // Lần này agent rộng từ lúc xin.
            (robot(root, Scope::Tenant), ""),
        ] {
            let (status, asked) = send("robot", Method::DELETE, &path, None, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{asked}");
            let approval = asked["data"]["id"].as_str().unwrap();
            let approve = format!("/api/v1/kernel/approvals/{approval}/approve");
            let (status, decided) = send("boss", Method::POST, &approve, None, None).await;
            assert_eq!(status, StatusCode::OK, "{decided}");
            app.users().set("robot", after);
            let (_, ran) = send("robot", Method::DELETE, &path, Some(approval), None).await;
            assert_eq!(ran["code"].as_str().unwrap_or_default(), code, "{ran}");
        }
    })
    .await
    .unwrap();
}
