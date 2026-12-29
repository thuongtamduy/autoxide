//! Nhân sự nền tảng làm việc ở một khách bằng lần cấp hỗ trợ, với `auth` và `privacy` thật: thứ họ để lại ở khách đó không bị dọn khi tài khoản
//! của họ còn, nhân sự của khách ghi thay được, và được dọn trong một ngày sau khi tài khoản đó bị xoá. Cả SQLite và Postgres.

use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "correct horse battery staple";

async fn app(test: &TestDatabase) -> TestApp {
    let dir = std::env::temp_dir().join(format!("autoxide-visitors-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &dir.join("mail").display().to_string())
        .tenant("shop")
        .principal_in("shop", "dpo", Principal::with_all_permissions(Uuid::from_u128(0xd90)))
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

/// `(số đồng ý đang có, nội dung các yêu cầu)` của `user` ở khách `shop`.
async fn left(app: &TestApp, user: Uuid) -> (usize, Vec<String>) {
    let path = format!("/privacy/users/{user}/consents");
    let (_, states) = call(app, Method::GET, &path, "dpo", "shop", None).await;
    let path = format!("/privacy/requests?user_id={user}&order=asc");
    let (_, requests) = call(app, Method::GET, &path, "dpo", "shop", None).await;
    let details = requests["data"].as_array().unwrap().iter();
    (
        states["data"].as_array().unwrap().len(),
        details.map(|request| request["details"].as_str().unwrap().to_owned()).collect(),
    )
}

#[tokio::test]
async fn nhan_su_nen_tang_de_lai_du_lieu_o_mot_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (platform, shop) = (app.default_tenant(), app.tenant("shop").await.unwrap());
        let accounts = app.api::<dyn Accounts>().unwrap();
        let mut ids = Vec::new();
        for (name, admin) in [("boss", true), ("agent", false), ("plain", false), ("second", true)] {
            let account = NewAccount::new(format!("{name}@platform.example"), name.to_owned())
                .password(Some(PASSWORD.to_owned()))
                .admin(admin);
            ids.push(accounts.create(&platform, account).await.unwrap().id);
        }
        let (agent_id, plain_id) = (ids[1], ids[2]);
        let boss =
            super::usable::kit::admin_login_in(&app, "default", "boss@platform.example", PASSWORD)
                .await;
        let role = json!({"name": "care", "permissions": ["auth.end_users.read"]});
        let (status, role) =
            call(&app, Method::POST, "/auth/roles", &boss, "default", Some(role)).await;
        assert_eq!(status, StatusCode::CREATED, "{role}");
        let role = role["data"]["id"].clone();
        let path = format!("/auth/users/{agent_id}/roles");
        let body = json!({"role_ids": [role]});
        let (status, _) = call(&app, Method::PUT, &path, &boss, "default", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        super::support_context::allow(&app, &shop, &boss, agent_id, &role).await;
        let body = json!({"email": "agent@platform.example", "password": PASSWORD});
        let login = app.post("/api/v1/auth/login").header("autoxide-tenant", "default").json(body);
        let agent = login.send().await.unwrap().json()["data"]["access_token"]
            .as_str()
            .unwrap()
            .to_owned();

        let body = json!({"key": "offers", "name": "Offers", "notice": "We send offers.", "data_kinds": ["email"]});
        let (status, purpose) =
            call(&app, Method::POST, "/privacy/purposes", "dpo", "shop", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{purpose}");

        // Nhân sự ghi thay: người đang có quyền vào thì được dù chưa để lại gì; người khác của nền tảng thì không.
        let ask = |user: Uuid| {
            json!({"user_id": user, "kind": "access", "channel": "paper", "details": "By letter."})
        };
        for (user, expected) in
            [(agent_id, StatusCode::CREATED), (plain_id, StatusCode::NOT_FOUND)]
        {
            let (status, body) =
                call(&app, Method::POST, "/privacy/requests", "dpo", "shop", Some(ask(user))).await;
            assert_eq!(status, expected, "{body}");
        }
        // Chính họ ghi ở khách `shop`.
        let path = format!("/privacy/me/consents/{}", purpose["data"]["id"].as_str().unwrap());
        let yes = json!({"granted": true, "notice_version": 1});
        let (status, body) = call(&app, Method::PUT, &path, &agent, "shop", Some(yes)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let own = json!({"kind": "access", "details": "My data, please."});
        let (status, body) =
            call(&app, Method::POST, "/privacy/me/requests", &agent, "shop", Some(own)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let kept = (1, vec!["By letter.".to_owned(), "My data, please.".to_owned()]);
        two_days_later(&app).await;
        assert_eq!(left(&app, agent_id).await, kept, "tài khoản của họ còn");

        // Lần cấp đã hết hạn: dữ liệu vẫn giữ, nhân sự vẫn ghi được yêu cầu của họ.
        let boss = {
            let login = super::usable::kit::admin_login_in;
            login(&app, "default", "second@platform.example", PASSWORD).await
        };
        let (status, body) =
            call(&app, Method::POST, "/privacy/requests", "dpo", "shop", Some(ask(agent_id))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        let path = format!("/auth/users/{agent_id}");
        let (status, body) = call(&app, Method::DELETE, &path, &boss, "default", None).await;
        assert!(status.is_success(), "{status:?} {body}");
        two_days_later(&app).await;
        assert_eq!(left(&app, agent_id).await, (0, vec![String::new(); 3]), "tài khoản của họ đã xoá");
        let (status, _) =
            call(&app, Method::POST, "/privacy/requests", "dpo", "shop", Some(ask(agent_id))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
