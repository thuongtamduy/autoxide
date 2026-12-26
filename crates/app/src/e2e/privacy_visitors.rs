//! Người của khách cha làm việc ở khách con bằng uỷ quyền, với `auth` và `privacy` thật: thứ họ để lại ở khách con không bị dọn khi tài khoản
//! gốc còn, nhân sự khách con ghi thay được, và được dọn trong một ngày sau khi tài khoản gốc bị xoá — dù hai khách ở chung hay khác
//! database, và cả khi máy chạy job không lo database của khách cha. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

/// Hai khách nằm ở đâu.
#[derive(Debug, Clone, Copy)]
enum Layout {
    SameDatabase,
    ChildApart,
    /// Khách cha ở database riêng mà máy này không chạy job cho (`AUTOXIDE_WORKER_PLACEMENTS`).
    ParentUnassigned,
}

async fn app(test: &TestDatabase, layout: Layout) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-visitors-{}", Uuid::now_v7()));
    let builder = TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string());
    let builder = match layout {
        Layout::SameDatabase => builder.tenant("parent").child_tenant("child", "parent", false),
        Layout::ChildApart => builder.tenant("parent").child_tenant("child", "parent", true),
        Layout::ParentUnassigned => builder
            .setting("AUTOXIDE_WORKER_PLACEMENTS", "main")
            .tenant_dedicated("parent")
            .child_tenant("child", "parent", false),
    };
    builder
        .principal_in("child", "dpo", Principal::with_all_permissions(Uuid::from_u128(0xd90)))
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_privacy::module())
        .build()
        .await
        .unwrap()
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    token: &str,
    tenant: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = app
        .request(method, &format!("/api/v1{path}"))
        .header("autoxide-tenant", tenant)
        .token(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.unwrap();
    let status = response.status_code();
    (status, if response.body().is_empty() { Value::Null } else { response.json() })
}

async fn two_days_later(app: &TestApp) {
    for _ in 0..8 {
        app.clock().advance(Duration::from_hours(6));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

/// `(số đồng ý đang có, nội dung các yêu cầu)` của `user` ở khách con.
async fn left(app: &TestApp, user: Uuid) -> (usize, Vec<String>) {
    let path = format!("/privacy/users/{user}/consents");
    let (_, states) = call(app, Method::GET, &path, "dpo", "child", None).await;
    let path = format!("/privacy/requests?user_id={user}&order=asc");
    let (_, requests) = call(app, Method::GET, &path, "dpo", "child", None).await;
    let details = requests["data"].as_array().unwrap().iter();
    (
        states["data"].as_array().unwrap().len(),
        details.map(|request| request["details"].as_str().unwrap().to_owned()).collect(),
    )
}

async fn check(layout: Layout) {
    TestDatabase::run(async |test| {
        let app = app(test, layout).await;
        let (parent, child) =
            (app.tenant("parent").await.unwrap(), app.tenant("child").await.unwrap());
        let apart = parent.placement() != child.placement();
        assert_eq!(apart, !matches!(layout, Layout::SameDatabase));
        let accounts = app.api::<dyn Accounts>().unwrap();
        let mut ids = Vec::new();
        for (name, admin) in [("boss", true), ("agent", false), ("plain", false), ("second", true)] {
            let account = NewAccount::new(format!("{name}@parent.example"), name.to_owned())
                .password(Some(PASSWORD.to_owned()))
                .admin(admin);
            ids.push(accounts.create(&parent, account).await.unwrap().id);
        }
        let (agent_id, plain_id) = (ids[1], ids[2]);
        let boss =
            super::usable::kit::admin_login_in(&app, "parent", "boss@parent.example", PASSWORD)
                .await;
        let role = json!({"name": "care", "permissions": ["auth.end_users.read"]});
        let (status, role) =
            call(&app, Method::POST, "/auth/roles", &boss, "parent", Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role = role["data"]["id"].clone();
        let path = format!("/auth/users/{agent_id}/roles");
        let body = json!({"role_ids": [role]});
        let (status, _) = call(&app, Method::PUT, &path, &boss, "parent", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        let body = json!({"child_tenant_id": child.id().as_uuid(), "role_id": role, "reason": "Care"});
        let (status, delegation) =
            call(&app, Method::POST, "/auth/delegations", &boss, "parent", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{delegation}");
        let body = json!({"email": "agent@parent.example", "password": PASSWORD});
        let login = app.post("/api/v1/auth/login").header("autoxide-tenant", "parent").json(body);
        let agent = login.send().await.unwrap().json()["data"]["access_token"]
            .as_str()
            .unwrap()
            .to_owned();

        let body = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
        let (status, purpose) =
            call(&app, Method::POST, "/privacy/purposes", "dpo", "child", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{purpose}");

        // Nhân sự ghi thay: người đang có quyền vào thì được dù chưa để lại gì; người khác của khách cha thì không.
        let ask = |user: Uuid| {
            json!({"user_id": user, "kind": "access", "channel": "paper", "details": "By letter."})
        };
        for (user, expected) in
            [(agent_id, StatusCode::CREATED), (plain_id, StatusCode::NOT_FOUND)]
        {
            let (status, body) =
                call(&app, Method::POST, "/privacy/requests", "dpo", "child", Some(ask(user))).await;
            assert_eq!(status, expected, "{body}");
        }
        // Chính họ ghi ở khách con.
        let path = format!("/privacy/me/consents/{}", purpose["data"]["id"].as_str().unwrap());
        let yes = json!({"granted": true, "notice_version": 1});
        let (status, body) = call(&app, Method::PUT, &path, &agent, "child", Some(yes)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let own = json!({"kind": "access", "details": "My data, please."});
        let (status, body) =
            call(&app, Method::POST, "/privacy/me/requests", &agent, "child", Some(own)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let kept = (1, vec!["By letter.".to_owned(), "My data, please.".to_owned()]);
        two_days_later(&app).await;
        assert_eq!(left(&app, agent_id).await, kept, "tài khoản gốc còn");

        // Hết quyền vào: dữ liệu vẫn giữ, nhân sự vẫn ghi được yêu cầu của họ.
        let boss = {
            let login = super::usable::kit::admin_login_in;
            login(&app, "parent", "second@parent.example", PASSWORD).await
        };
        let path = format!("/auth/delegations/{}", delegation["data"]["id"].as_str().unwrap());
        let (status, body) = call(&app, Method::DELETE, &path, &boss, "parent", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) =
            call(&app, Method::POST, "/privacy/requests", "dpo", "child", Some(ask(agent_id))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let path = format!("/auth/users/{agent_id}");
        let (status, body) = call(&app, Method::DELETE, &path, &boss, "parent", None).await;
        assert!(status.is_success(), "{status:?} {body}");
        two_days_later(&app).await;
        assert_eq!(left(&app, agent_id).await, (0, vec![String::new(); 3]), "tài khoản gốc đã xoá");
        let (status, _) =
            call(&app, Method::POST, "/privacy/requests", "dpo", "child", Some(ask(agent_id))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_khach_chung_database() {
    check(Layout::SameDatabase).await;
}

#[tokio::test]
async fn khach_con_o_database_rieng() {
    check(Layout::ChildApart).await;
}

#[tokio::test]
async fn may_khong_lo_database_cua_khach_cha() {
    check(Layout::ParentUnassigned).await;
}
