//! `If-Match` / `If-None-Match` (MCP: `version`) của các lệnh xoá, thay role và membership, luật kích hoạt, số điện thoại: bản
//! ghi đã đổi từ lúc người gọi đọc thì 412, không ghi gì. Rào quyền: `guardrail_cache_tests.rs`. Cả SQLite và Postgres.

use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{app, call_with};
use crate::testing::Services;
use crate::tools::admin_tests::{boss, refused, run};
use crate::user::NewUser;

const CHANGED: (StatusCode, &str) = (StatusCode::PRECONDITION_FAILED, "precondition_failed");

/// Gọi REST kèm một header điều kiện; trả trạng thái, `ETag`, thân.
async fn with(
    app: &TestApp,
    session: &str,
    (method, path): (&str, &str),
    condition: Option<(&str, &str)>,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut headers = vec![("authorization", session)];
    headers.extend(condition);
    let (status, answered, body) = call_with(app, method, path, &headers, body).await;
    (status, answered["etag"].to_owned(), body)
}

fn code(answer: &(StatusCode, String, Value)) -> (StatusCode, &str) {
    (answer.0, answer.2["code"].as_str().unwrap_or_default())
}

async fn person(services: &Services, email: &str, end_user: bool) -> Uuid {
    let input = NewUser { email: email.to_owned(), name: "Bob".to_owned(), password: None };
    let (tenant, actor) = (&services.tenant, Actor::system());
    let made = if end_user {
        services.users.create_end_user(tenant, actor, input).await
    } else {
        services.users.create(tenant, actor, input).await
    };
    made.unwrap().id
}

async fn role(app: &TestApp, session: &str, name: &str) -> String {
    let body = json!({"name": name, "permissions": ["notes.write"]});
    let (status, _, made) = with(app, session, ("POST", "/roles"), None, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["data"]["id"].as_str().unwrap().to_owned()
}

/// Xoá người dùng, người dùng cuối, role, tài khoản dịch vụ, nhà cung cấp đăng nhập: bản đã đọc cũ thì không xoá, qua cả REST
/// lẫn MCP; đúng bản thì xoá.
#[tokio::test]
async fn xoa_theo_ban_da_doc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;
        let service = json!({"name": "robot"});
        let made = with(&app, &session, ("POST", "/service-accounts"), None, Some(service)).await;
        let robot = made.2["data"]["id"].as_str().unwrap().to_owned();
        let provider = json!({
            "slug": "corp", "kind": "oidc", "name": "Corp", "client_id": "x",
            "issuer": "https://id.example.com", "redirect_uris": ["https://app.example.com/in"],
        });
        let made = with(&app, &session, ("POST", "/oidc-providers"), None, Some(provider)).await;
        let provider = made.2["data"]["id"].as_str().unwrap().to_owned();
        let bob = person(&services, "bob@example.com", false).await.to_string();
        let ann = person(&services, "ann@example.com", true).await.to_string();
        let editor = role(&app, &session, "editor").await;
        let rename = json!({"name": "Renamed"});
        let rewrite = json!({"name": "renamed", "permissions": []});
        for (place, id, edit, body, tool_name) in [
            ("/users", &bob, "PATCH", &rename, "auth.delete_user"),
            ("/end-users", &ann, "PATCH", &rename, "auth.delete_end_user"),
            ("/service-accounts", &robot, "PATCH", &rename, "auth.delete_service_account"),
            ("/oidc-providers", &provider, "PATCH", &rename, "auth.delete_oidc_provider"),
            ("/roles", &editor, "PUT", &rewrite, "auth.delete_role"),
        ] {
            let path = format!("{place}/{id}");
            let (status, old, read) = with(&app, &session, ("GET", &path), None, None).await;
            assert_eq!(status, StatusCode::OK, "{path}: {read}");
            assert!(!old.is_empty(), "{path} has no ETag");
            let changed = with(&app, &session, (edit, &path), None, Some(body.clone())).await;
            assert_eq!(changed.0, StatusCode::OK, "{path}: {}", changed.2);
            let seen = Some(("if-match", old.as_str()));
            let late = with(&app, &session, ("DELETE", &path), seen, None).await;
            assert_eq!(code(&late), CHANGED, "{path}: {}", late.2);
            let late = tool(tool_name, json!({"id": id, "version": old}));
            let late = client.call_tool(late).await.unwrap();
            assert_eq!(refused(&late), "precondition_failed", "{tool_name}");
            let seen = Some(("if-match", changed.1.as_str()));
            let gone = with(&app, &session, ("DELETE", &path), seen, None).await;
            assert_eq!(gone.0, StatusCode::NO_CONTENT, "{path}: {}", gone.2);
        }
    })
    .await
    .unwrap();
}

/// Tool sửa nhận `version`: `updated_at` trong câu trả lời của chính nó hay `ETag` của REST.
#[tokio::test]
async fn tool_sua_theo_ban_da_doc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;
        let made = json!({"name": "robot"});
        let robot = run(&client, "auth.create_service_account", made).await["data"].clone();
        let bob = person(&services, "bob@example.com", false).await;
        let bob = run(&client, "auth.get_user", json!({"id": bob})).await["data"].clone();
        let ann = person(&services, "ann@example.com", true).await;
        let ann = run(&client, "auth.get_end_user", json!({"id": ann})).await["data"].clone();
        let editor = role(&app, &session, "editor").await;
        let editor = run(&client, "auth.get_role", json!({"id": editor})).await["data"].clone();
        for (name, record) in [
            ("auth.update_user", bob),
            ("auth.update_end_user", ann),
            ("auth.update_service_account", robot),
            ("auth.replace_role", editor),
        ] {
            let input = |name: &str, version: &Value| {
                json!({"id": record["id"], "name": name, "version": version})
            };
            let first = run(&client, name, input("first", &record["updated_at"])).await;
            let late = client.call_tool(tool(name, input("late", &record["updated_at"]))).await;
            assert_eq!(refused(&late.unwrap()), "precondition_failed", "{name}");
            let next = run(&client, name, input("next", &first["data"]["updated_at"])).await;
            assert_eq!(next["data"]["name"], "next", "{name}: {next}");
        }
    })
    .await
    .unwrap();
}

/// Role và membership của một người: phiên bản là của tài khoản, đổi theo mọi đường ghi membership (kể cả nhận lời mời), và
/// câu trả lời mang phiên bản mới để sửa tiếp.
#[tokio::test]
async fn thay_role_va_membership_theo_ban_da_doc() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;
        let tenant = &services.tenant;
        let bob = person(&services, "bob@example.com", false).await;
        let (editor, writer) =
            (role(&app, &session, "editor").await, role(&app, &session, "writer").await);
        let user = format!("/users/{bob}");
        let version = async || with(&app, &session, ("GET", &user), None, None).await.1;
        let roles = json!({"role_ids": [editor]});
        let memberships = json!({"memberships": [
            {"org_id": tenant.id().as_uuid(), "role_ids": [writer]},
        ]});
        for (path, body) in
            [(format!("{user}/roles"), &roles), (format!("{user}/memberships"), &memberships)]
        {
            let old = version().await;
            let seen = Some(("if-match", old.as_str()));
            let first = with(&app, &session, ("PUT", &path), seen, Some(body.clone())).await;
            assert_eq!(first.0, StatusCode::OK, "{path}: {}", first.2);
            assert_eq!(first.1, version().await, "{path}");
            let late = with(&app, &session, ("PUT", &path), seen, Some(body.clone())).await;
            assert_eq!(code(&late), CHANGED, "{path}: {}", late.2);
            let seen = Some(("if-match", first.1.as_str()));
            let next = with(&app, &session, ("PUT", &path), seen, Some(body.clone())).await;
            assert_eq!(next.0, StatusCode::OK, "{path}: {}", next.2);
        }
        // Người không có thật vẫn là 404, không phải 412.
        let nobody = format!("/users/{}/roles", Uuid::now_v7());
        let seen = Some(("if-match", "\"1\""));
        let missing = with(&app, &session, ("PUT", &nobody), seen, Some(roles.clone())).await;
        assert_eq!(code(&missing), (StatusCode::NOT_FOUND, "auth.user_not_found"));

        // Thêm role không qua hai lệnh trên cũng đổi phiên bản.
        let old = version().await;
        let write = tenant.db().begin_write().await.unwrap();
        let given = [Uuid::parse_str(&editor).unwrap()].into();
        let root = tenant.id().as_uuid();
        crate::role::add_roles(&write, tenant, bob, root, &given).await.unwrap();
        write.commit().await.unwrap();
        for (name, input) in [
            ("auth.set_user_roles", json!({"role_ids": [writer]})),
            ("auth.set_memberships", json!({"memberships": []})),
        ] {
            let mut input = input;
            input["user_id"] = json!(bob);
            input["version"] = json!(old);
            let late = client.call_tool(tool(name, input.clone())).await.unwrap();
            assert_eq!(refused(&late), "precondition_failed", "{name}");
            input["version"] = json!(version().await);
            run(&client, name, input).await;
        }
    })
    .await
    .unwrap();
}

/// Luật kích hoạt và số điện thoại của người khác: lệnh "tạo lần đầu hoặc thay" nhận cả "tôi thấy chưa có gì".
#[tokio::test]
async fn tao_hoac_thay_theo_dieu_da_thay() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let (session, client) = boss(&app, &services).await;
        let bob = person(&services, "bob@example.com", false).await;
        let editor = role(&app, &session, "editor").await;
        let absent = Some(("if-none-match", "*"));
        let cases = [
            (format!("/roles/{editor}/activation"), json!({"max_minutes": 30}), false),
            (format!("/users/{bob}/phone"), json!({"phone": "+84912345678"}), true),
        ];
        for (path, body, in_body) in cases {
            let put = async |seen| {
                let body = Some(body.clone());
                with(&app, &session, ("PUT", &path), seen, body).await
            };
            let version = |answer: &(StatusCode, String, Value)| {
                if in_body {
                    answer.2["data"]["version"].as_str().unwrap_or_default().to_owned()
                } else {
                    answer.1.clone()
                }
            };
            // Chưa có gì để thay.
            let early = put(Some(("if-match", "\"1\""))).await;
            assert_eq!(code(&early), CHANGED, "{path}: {}", early.2);
            let first = put(absent).await;
            assert_eq!(first.0, StatusCode::OK, "{path}: {}", first.2);
            assert_eq!(code(&put(absent).await), CHANGED, "{path}");
            let read = with(&app, &session, ("GET", &path), None, None).await;
            let old = version(&read);
            assert_eq!(old, version(&first), "{path}");
            let second = put(Some(("if-match", &old))).await;
            assert_eq!(second.0, StatusCode::OK, "{path}: {}", second.2);
            assert_eq!(code(&put(Some(("if-match", &old))).await), CHANGED, "{path}");
            let gone = with(&app, &session, ("DELETE", &path), Some(("if-match", &old)), None);
            assert_eq!(code(&gone.await), CHANGED, "{path}");
            let now = version(&second);
            let gone = with(&app, &session, ("DELETE", &path), Some(("if-match", &now)), None);
            assert_eq!(gone.await.0, StatusCode::NO_CONTENT, "{path}");
        }
        // Hai người cùng thấy "chưa có": đúng một người tạo được.
        for path in [format!("/roles/{editor}/activation"), format!("/users/{bob}/phone")] {
            let body = if path.contains("phone") {
                json!({"phone": "+84912345678"})
            } else {
                json!({"max_minutes": 30})
            };
            let put = || with(&app, &session, ("PUT", &path), absent, Some(body.clone()));
            let (a, b) = tokio::join!(put(), put());
            let mut statuses = [a.0.as_u16(), b.0.as_u16()];
            statuses.sort_unstable();
            assert_eq!(statuses, [200, 412], "{path}: {} {}", a.2, b.2);
        }
        let late = json!({"id": bob, "phone": "+84987654321", "version": "1"});
        let late = client.call_tool(tool("auth.set_user_phone", late)).await.unwrap();
        assert_eq!(refused(&late), "precondition_failed");
        let late = json!({"id": bob, "version": "1"});
        let late = client.call_tool(tool("auth.remove_user_phone", late)).await.unwrap();
        assert_eq!(refused(&late), "precondition_failed");
        let phone = run(&client, "auth.get_user_phone", json!({"id": bob})).await;
        let seen = json!({"id": bob, "version": phone["data"]["version"]});
        run(&client, "auth.remove_user_phone", seen).await;
    })
    .await
    .unwrap();
}

/// Nhóm SCIM cấp role ở một nút ngừng hoạt động: không đặt được luật mới ở đó, và luật có sẵn không thêm ai ở đó nữa; các luật
/// khác của cùng nhóm vẫn áp. Nút hoạt động lại thì lần đồng bộ sau thêm.
#[tokio::test]
async fn nhom_scim_khong_cap_role_o_nut_ngung_hoat_dong() {
    use crate::scim::tests::{scim, setup, user_body};
    TestDatabase::run(async |test| {
        let (app, services, admin, token) = setup(test).await;
        let tenant = &services.tenant;
        let unit = OrgId::from_uuid(Uuid::now_v7());
        let all = autoxide_testkit::all_tenants(&services.database);
        let write = all.begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let writable = async |on: bool| {
            let write = all.begin_write().await.unwrap();
            OrgTree::set_writable(&write, tenant.id(), unit, on).await.unwrap();
            write.commit().await.unwrap();
        };
        let (editor, writer) =
            (role(&app, &admin, "editor").await, role(&app, &admin, "writer").await);
        let group = json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"], "displayName": "Team",
        });
        let (_, group) = scim(&app, "POST", "/Groups", &token, Some(group)).await;
        let map = async |org: Uuid, role: &str| {
            let body = json!({"group_id": group["id"], "org_id": org, "role_id": role});
            with(&app, &admin, ("POST", "/scim/group-mappings"), None, Some(body)).await
        };
        assert_eq!(map(unit.as_uuid(), &editor).await.0, StatusCode::CREATED);
        assert_eq!(map(root.as_uuid(), &writer).await.0, StatusCode::CREATED);
        writable(false).await;
        let frozen = map(unit.as_uuid(), &writer).await;
        assert_eq!(code(&frozen), (StatusCode::FORBIDDEN, "org_frozen"), "{}", frozen.2);

        let (_, ann) =
            scim(&app, "POST", "/Users", &token, Some(user_body("ann@example.com", "ann"))).await;
        let ann = ann["id"].as_str().unwrap();
        let members = async |op: &str| {
            let body = json!({
                "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations": [{"op": op, "path": "members", "value": [{"value": ann}]}],
            });
            let path = format!("/Groups/{}", group["id"].as_str().unwrap());
            let (status, body) = scim(&app, "PATCH", &path, &token, Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        };
        let units = async || {
            let path = format!("/users/{ann}/memberships");
            let (_, _, held) = with(&app, &admin, ("GET", &path), None, None).await;
            let held = held["data"].as_array().unwrap().clone();
            held.iter().map(|entry| entry["org_id"].clone()).collect::<Vec<Value>>()
        };
        members("add").await;
        assert_eq!(units().await, [json!(root.as_uuid())]);
        members("remove").await;
        writable(true).await;
        members("add").await;
        assert_eq!(units().await.len(), 2);
    })
    .await
    .unwrap();
}
