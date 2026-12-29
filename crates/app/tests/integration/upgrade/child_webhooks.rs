//! Bản 0.9 cho người của khách cha vào khách con bằng uỷ quyền, và họ dựng được webhook của cả khách con ở đó. Bản này không
//! còn uỷ quyền: binary 0.9 thật dựng webhook như vậy, `autoxide upgrade` phải tạm dừng nó — event của khách con không chảy
//! tiếp tới địa chỉ do người không còn quyền chọn.

use super::matrix::{SECRET_KEY, database_url, environments, previous_binary, upgrade};
use super::*;

const AGENT: &str = "agent@parent.example";

/// Các endpoint `(mô tả, lý do tạm dừng)` còn bật hay đã tắt (`off`).
async fn endpoints(url: &str, off: bool) -> Vec<(String, Option<String>)> {
    use sea_orm::ConnectionTrait as _;
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = connection.get_database_backend();
    let state = if off { "NOT NULL" } else { "NULL" };
    let sql = format!(
        "SELECT description, paused_reason FROM webhooks_endpoint WHERE disabled_at IS {state} ORDER BY description"
    );
    let rows = connection
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap();
    let read = |row: &sea_orm::QueryResult| {
        (row.try_get_by_index(0).unwrap(), row.try_get_by_index(1).unwrap())
    };
    let found = rows.iter().map(read).collect();
    connection.close().await.unwrap();
    found
}

/// Phần `data` của câu trả lời, phải là 2xx.
fn data(answer: Answer, what: &str) -> Value {
    assert!((200..300).contains(&answer.status), "{what}: {} {}", answer.status, answer.body);
    answer.body["data"].clone()
}

/// Đăng nhập vào khách `parent` (chế độ nhiều khách phải nêu khách), thêm mã TOTP khi đã bật. Trả access token.
async fn sign_in(api: &Api, email: &str) -> String {
    let headers = [("autoxide-tenant", "parent")];
    let body = Body::Json(json!({"email": email, "password": PASSWORD}));
    let mut login = api.call("POST", "/api/v1/auth/login", None, &headers, Some(body)).await;
    if login.status == 202 {
        let code = api.totp_code().await;
        let body = Body::Json(json!({"mfa_token": login.body["data"]["mfa_token"], "code": code}));
        login = api.call("POST", "/api/v1/auth/login/mfa", None, &headers, Some(body)).await;
    }
    data(login, "sign in")["access_token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn webhook_dung_qua_uy_quyen_thi_tam_dung_khi_nang_cap() {
    let Some(binary) = previous_binary() else { return };
    TestDatabase::run(async |test| {
        let directory = WorkDir::new();
        let extra = [("AUTOXIDE_TENANCY_MODE", "multi"), ("AUTOXIDE_SECRET_KEY", SECRET_KEY)];
        let port = free_port();
        let url = database_url(test);
        let (old_environment, new_environment, old_version) =
            environments(&binary, directory.path(), &url, port, &extra);
        if old_version >= (0, 10, 0) {
            eprintln!("skipped: the old release has no child tenants either");
            return;
        }
        let old = |arguments: &[&str], input: Option<&str>| {
            let output = old_release(&binary, directory.path(), &old_environment, arguments, input);
            assert!(output.status.success(), "old `{}`: {}", arguments.join(" "), text(&output));
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        old(&["migrate", "up"], None);
        // ID ở cột đầu, slug ở cột hai.
        let id_of = |slug: &str| {
            let list = old(&["tenant", "list"], None);
            let line = list.lines().find(|line| line.split_whitespace().nth(1) == Some(slug));
            line.unwrap().split_whitespace().next().unwrap().to_owned()
        };
        // Khách nền tảng (`default`) không uỷ quyền được: khách cha là một khách thường.
        old(&["tenant", "create", "--slug", "parent", "--name", "Parent"], None);
        let parent = id_of("parent");
        let child = ["tenant", "create", "--slug", "child", "--name", "Child", "--parent", &parent];
        old(&child, None);
        let user = ["user", "create", "--tenant", "parent", "--password-stdin", "--email"];
        old(&[&user[..], &[EMAIL, "--name", "Boss", "--admin"]].concat(), Some(PASSWORD));
        old(&[&user[..], &[AGENT, "--name", "Agent"]].concat(), Some(PASSWORD));

        let api = Api::new(port);
        let server = OldServer::start(&binary, directory.path(), &old_environment);
        api.wait_ready(|| server.logs()).await;
        // Quản trị viên của khách cha phải bật TOTP mới có quyền.
        let token = sign_in(&api, EMAIL).await;
        api.turn_on_totp(&token).await;
        let boss = sign_in(&api, EMAIL).await;
        let boss = boss.as_str();
        let role = json!({"name": "hooks", "permissions": ["webhooks.manage", "auth.roles.read"]});
        let role = data(api.post("/api/v1/auth/roles", Some(boss), role).await, "role")["id"].clone();
        let users = data(api.get("/api/v1/auth/users", boss).await, "users");
        let users = users.as_array().unwrap();
        let agent = users.iter().find(|user| user["email"] == AGENT).unwrap()["id"].as_str().unwrap();
        let path = format!("/api/v1/auth/users/{agent}/roles");
        let body = Body::Json(json!({"role_ids": [role]}));
        data(api.call("PUT", &path, Some(boss), &[], Some(body)).await, "roles");
        let grant = json!({"child_tenant_id": id_of("child"), "role_id": role, "reason": "Runs the webhooks"});
        data(api.post("/api/v1/auth/delegations", Some(boss), grant).await, "delegation");

        let agent = sign_in(&api, AGENT).await;
        let agent = agent.as_str();
        for (tenant, description) in [("child", "in the child"), ("parent", "at home")] {
            let hook = json!({
                "url": "https://example.com/hook", "description": description, "events": ["auth.role_created"],
            });
            let headers = [("autoxide-tenant", tenant)];
            let made = api.call("POST", "/api/v1/webhooks", Some(agent), &headers, Some(Body::Json(hook)));
            data(made.await, description);
        }
        server.stop().await;
        let host = on_host(directory.path(), &url);
        assert_eq!(endpoints(&host, true).await, [], "both are on before the upgrade");

        upgrade(directory.path(), &new_environment, &["--backup-dir", "data/upgrade-backup"]);
        let paused = ("in the child".to_owned(), Some("creator_outside_tenant".to_owned()));
        assert_eq!(endpoints(&host, true).await, [paused]);
        assert_eq!(endpoints(&host, false).await, [("at home".to_owned(), None)]);
    })
    .await
    .unwrap();
}
