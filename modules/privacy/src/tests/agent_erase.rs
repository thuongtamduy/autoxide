//! Agent xoá người không có tài khoản qua bộ duyệt lệnh: `privacy.requests.manage` đòi ở nút gốc, nên người duyệt cũng phải
//! giữ nó ở gốc; người chỉ giữ ở một nhánh không tự xoá được thì cũng không duyệt cho agent xoá.

use std::sync::Arc;

use autoxide_kernel::access::ActorKind;
use serde_json::json;

use super::accounts::{Accounts, Gate};
use super::finishing::{Shelf, ShelfModule};
use super::*;

#[tokio::test]
async fn nguoi_o_nhanh_khong_duyet_duoc_lenh_xoa_ca_khach() {
    TestDatabase::run(async |test| {
        let (gate, shelf) = (Arc::new(Gate::default()), Arc::new(Shelf::default()));
        let robot = Principal::new(Uuid::from_u128(0x90b), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0x90c))
            .with_actor_kind(ActorKind::Agent);
        let branch = OrgId::from_uuid(Uuid::from_u128(0xb4a));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Tenant)).collect();
        let app = TestApp::builder(test)
            .user("dpo", DPO, &ALL)
            .principal("robot", robot)
            .member("branch", 0xb4b, branch, &grants)
            .module(Accounts::new(gate.clone()))
            .module(crate::module())
            .module(ShelfModule(shelf.clone()))
            .build()
            .await
            .unwrap();
        let absent = Uuid::from_u128(BOB);
        shelf.items.lock().unwrap().insert(absent, 3);
        gate.elsewhere.lock().unwrap().insert(absent);
        let body = Some(json!({"kind": "user", "value": absent}));
        let (status, body) = rest(&app, "POST", "/subjects/resolve", "dpo", body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let settle = async || {
            while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
        };
        let left = || shelf.items.lock().unwrap()[&absent];

        let path = format!("/subjects/{absent}/erase");
        let (status, body) = rest(&app, "POST", &path, "branch", Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "org_out_of_scope");

        let send = async |approval: Option<&str>| {
            let path = format!("/api/v1/privacy/subjects/{absent}/erase");
            let mut request = app.post(&path).token("robot").json(json!({}));
            if let Some(approval) = approval {
                request = request.header("Autoxide-Approval", approval);
            }
            request.send().await.unwrap()
        };
        let asked = send(None).await;
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let asked = asked.json()["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/kernel/approvals/{asked}/approve");
        let refused = app.post(&path).token("branch").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(refused.json()["code"], "kernel.approval_out_of_scope");
        let waiting = send(Some(&asked)).await;
        assert_eq!(waiting.status_code(), StatusCode::CONFLICT, "{}", waiting.text());
        settle().await;
        assert_eq!(left(), 3, "nothing erased");

        // Yêu cầu vẫn chờ: người giữ ở gốc duyệt thì lệnh chạy, mọi module dọn.
        let approved = app.post(&path).token("dpo").send().await.unwrap();
        assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
        let done = send(Some(&asked)).await;
        assert_eq!(done.status_code(), StatusCode::NO_CONTENT, "{}", done.text());
        settle().await;
        assert_eq!(left(), 0);
    })
    .await
    .unwrap();
}
