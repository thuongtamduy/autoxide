//! API key gắn đơn vị (`org_id`) trên tài khoản, membership, role, người dùng cuối: chỉ thấy và chỉ quản tài khoản mà MỌI
//! membership nằm trong nhánh của key; thứ của cả khách (người dùng cuối, tài khoản mới, định nghĩa role) thì không. REST và
//! MCP như nhau; key không gắn đơn vị giữ nguyên. Cả SQLite và Postgres.

use std::collections::BTreeSet;

use autoxide_kernel::access::Scope;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app_built, bearer, call, call_with};
use crate::role::RoleInput;
use crate::role::entity::UserRoleRow;
use crate::testing::Services;
use crate::user::NewUser;

const OUTSIDE: (StatusCode, &str) = (StatusCode::FORBIDDEN, "org_out_of_scope");
const STRONGER: (StatusCode, &str) = (StatusCode::FORBIDDEN, "auth.target_has_more_permissions");

/// Một tài khoản của cửa hàng: tên, ID, mọi membership có nằm trong nhánh A không, có phải tài khoản dịch vụ không.
struct Account {
    name: &'static str,
    id: Uuid,
    inside: bool,
    service: bool,
}

/// Cây `root > (a > a1), b`; mọi role ở đây không cấp permission nào, nên chỉ đơn vị quyết ai quản được ai.
struct Shop {
    app: TestApp,
    services: Services,
    session: String,
    root: OrgId,
    a: OrgId,
    a1: OrgId,
    b: OrgId,
    label: Uuid,
    accounts: Vec<Account>,
    buyer: Uuid,
}

async fn role(services: &Services, name: &str, denies: &[&str]) -> Uuid {
    let input = RoleInput {
        denies: denies.iter().map(|name| (*name).to_owned()).collect(),
        requires_mfa: false,
        grants: Vec::<(String, Scope)>::new(),
        name: name.to_owned(),
        description: String::new(),
        permissions: Vec::new(),
    };
    services.roles.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

fn person(name: &str) -> NewUser {
    NewUser {
        email: format!("{name}@example.com"),
        name: name.to_owned(),
        password: Some(PASSWORD.to_owned()),
    }
}

impl Shop {
    async fn open(test: &TestDatabase) -> Shop {
        // Test gọi mọi endpoint, mọi tool cho từng tài khoản bằng một key: vượt mức mặc định của mỗi key.
        let (app, services) = app_built(test, false, |builder| {
            builder
                .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "60000")
                .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_BURST", "10000")
        })
        .await;
        let tenant = services.tenant.clone();
        let [a, a1, b] = std::array::from_fn(|_| OrgId::from_uuid(Uuid::now_v7()));
        let write = tenant.db().begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for (unit, parent) in [(a, root), (a1, a), (b, root)] {
            OrgTree::insert(&write, tenant.id(), unit, parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let label = role(&services, "label", &[]).await;
        let barred = role(&services, "barred", &["notes.write"]).await;
        let system = Actor::system();
        services.users.create_with_roles(&tenant, system, person("root"), true).await.unwrap();
        let session = bearer(&app, "root@example.com", PASSWORD).await;

        // `org_id` NULL: dòng cũ của nút gốc. `hours`: chỉ có hiệu lực trong một dải địa chỉ không ai dùng.
        let hours = r#"{"allowed_ips":["203.0.113.0/24"]}"#;
        type Held = Vec<(Option<OrgId>, Uuid, Option<&'static str>)>;
        let plan: Vec<(&'static str, bool, bool, Held)> = vec![
            ("in-a", true, false, vec![(Some(a), label, None)]),
            ("in-a1", true, false, vec![(Some(a), label, None), (Some(a1), label, None)]),
            ("barred-a", true, false, vec![(Some(a), barred, None)]),
            ("hours-a", true, false, vec![(Some(a), label, Some(hours))]),
            ("in-b", false, false, vec![(Some(b), label, None)]),
            ("in-a-b", false, false, vec![(Some(a), label, None), (Some(b), label, None)]),
            ("a-barred-b", false, false, vec![(Some(a), label, None), (Some(b), barred, None)]),
            (
                "a-hours-b",
                false,
                false,
                vec![(Some(a), label, None), (Some(b), label, Some(hours))],
            ),
            ("in-root", false, false, vec![(Some(root), label, None)]),
            ("a-old-root", false, false, vec![(Some(a), label, None), (None, barred, None)]),
            ("nowhere", false, false, vec![]),
            ("robot-a", true, true, vec![(Some(a), label, None)]),
            ("robot-b", false, true, vec![(Some(b), label, None)]),
            ("robot-new", false, true, vec![]),
        ];
        let mut accounts = Vec::new();
        for (name, inside, service, held) in plan {
            let id = if service {
                let body = Some(json!({"name": name}));
                let (status, _, made) =
                    call(&app, "POST", "/service-accounts", Some(&session), body).await;
                assert_eq!(status, StatusCode::CREATED, "{made}");
                made["data"]["id"].as_str().unwrap().parse().unwrap()
            } else {
                services.users.create(&tenant, system, person(name)).await.unwrap().id
            };
            let write = tenant.db().begin_write().await.unwrap();
            for (org, role_id, conditions) in held {
                let row = UserRoleRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    user_id: id,
                    role_id,
                    org_id: org.map(|org| org.as_uuid()),
                    created_at: Timestamp::now(),
                    conditions: conditions.map(str::to_owned),
                    eligible: false,
                };
                write.insert(row).exec().await.unwrap();
            }
            write.commit().await.unwrap();
            accounts.push(Account { name, id, inside, service });
        }
        let buyer =
            services.users.create_end_user(&tenant, system, person("buyer")).await.unwrap().id;
        Shop { app, services, session, root, a, a1, b, label, accounts, buyer }
    }

    /// Key mới của quản trị viên, gắn `unit` (`None`: cả khách): header `Authorization`.
    async fn key(&self, unit: Option<OrgId>, permissions: &[&str]) -> String {
        let body = json!({
            "name": "ops", "current_password": PASSWORD, "permissions": permissions,
            "org_id": unit.map(|unit| unit.as_uuid()),
        });
        let (status, _, made) = self.send(&self.session, "POST", "/api-keys", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        format!("Bearer {}", made["data"]["key"].as_str().unwrap())
    }

    async fn send(
        &self,
        who: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, (), Value) {
        let (status, _, answer) = call(&self.app, method, path, Some(who), body).await;
        (status, (), answer)
    }

    async fn refuses(
        &self,
        who: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        with: (StatusCode, &str),
    ) {
        let (status, (), answer) = self.send(who, method, path, body).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (with.0, Some(with.1)),
            "{method} {path}: {answer}"
        );
    }

    async fn allows(&self, who: &str, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, (), answer) = self.send(who, method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {answer}");
        answer
    }

    /// Tool MCP `name` gọi bằng `who`: nội dung, hay mã lỗi.
    async fn tool(&self, who: &str, name: &str, input: Value) -> Result<Value, String> {
        let client = self.app.mcp(who.trim_start_matches("Bearer ")).await.unwrap();
        let answer = client.call_tool(tool(name, input)).await.unwrap();
        client.cancel().await.unwrap();
        let failed = answer.is_error == Some(true);
        let content = answer.structured_content.unwrap();
        if failed { Err(content["code"].as_str().unwrap().to_owned()) } else { Ok(content) }
    }

    fn ids(&self, wanted: impl Fn(&Account) -> bool) -> BTreeSet<Uuid> {
        self.accounts.iter().filter(|account| wanted(account)).map(|account| account.id).collect()
    }

    fn id(&self, name: &str) -> Uuid {
        self.accounts.iter().find(|account| account.name == name).unwrap().id
    }
}

/// Trường `field` (một ID) của mọi dòng trong trang.
fn listed(page: &Value, field: &str) -> BTreeSet<Uuid> {
    let rows = page["data"].as_array().unwrap();
    rows.iter().map(|row| row[field].as_str().unwrap().parse().unwrap()).collect()
}

const READ: [&str; 7] = [
    "auth.passkeys.read",
    "auth.users.read",
    "auth.roles.read",
    "auth.service_accounts.read",
    "auth.identity_verifications.read",
    "auth.end_users.read",
    "auth.api_keys.manage",
];

#[tokio::test]
async fn doc_chi_thay_tai_khoan_trong_nhanh() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let bound = shop.key(Some(shop.a), &READ).await;
        let wide = shop.key(None, &READ).await;
        let people = shop.ids(|account| account.inside && !account.service);
        let robots = shop.ids(|account| account.inside && account.service);
        let mine = shop.ids(|account| account.inside);

        let page = shop.allows(&bound, "GET", "/users?limit=100&count=true", None).await;
        assert_eq!(listed(&page, "id"), people, "{page}");
        assert_eq!(page["pagination"]["total"], people.len(), "{page}");
        let page = shop.tool(&bound, "auth.list_users", json!({"limit": 100})).await.unwrap();
        assert_eq!(listed(&page, "id"), people, "{page}");
        let page = shop.allows(&bound, "GET", "/service-accounts?limit=100", None).await;
        assert_eq!(listed(&page, "id"), robots, "{page}");
        let page = shop.tool(&bound, "auth.list_service_accounts", json!({})).await.unwrap();
        assert_eq!(listed(&page, "id"), robots, "{page}");
        // Tìm kiếm chung: cùng tập với danh sách người dùng (kernel chỉ hỏi nguồn này khi key nêu đơn vị của nó).
        let unit = shop.a.as_uuid();
        for (who, query, seen) in [
            (&bound, format!("in-a&org_id={unit}"), vec!["in-a", "in-a1"]),
            (&bound, format!("in-a&org_id={unit}&scope=subtree"), vec!["in-a", "in-a1"]),
            (&wide, "in-a".to_owned(), vec!["in-a", "in-a1", "in-a-b"]),
        ] {
            let find = shop.app.get(&format!("/api/v1/kernel/find?q={query}"));
            let found = find.header("authorization", who).send().await.unwrap().json();
            assert_eq!(found["data"]["groups"][0]["kind"], "auth.user", "{query}: {found}");
            let items = json!({"data": found["data"]["groups"][0]["items"]});
            let seen: BTreeSet<Uuid> = seen.into_iter().map(|name| shop.id(name)).collect();
            assert_eq!(listed(&items, "id"), seen, "{query}: {found}");
        }
        // Danh sách membership: đúng những tài khoản đó, kể cả khi hỏi kèm nút trên hay nút khác.
        let page = shop.allows(&bound, "GET", "/memberships?limit=100", None).await;
        assert_eq!(listed(&page, "user_id"), mine, "{page}");
        let page = shop.tool(&bound, "auth.list_memberships", json!({"limit": 100})).await.unwrap();
        assert_eq!(listed(&page, "user_id"), mine, "{page}");
        for (query, seen) in [
            (format!("org_id={}&inherited=true", shop.a1.as_uuid()), mine.clone()),
            (format!("org_id={}", shop.b.as_uuid()), BTreeSet::new()),
            (format!("org_id={}", shop.root.as_uuid()), BTreeSet::new()),
            (format!("user_id={}", shop.id("in-a-b")), BTreeSet::new()),
        ] {
            let page = shop.allows(&bound, "GET", &format!("/memberships?{query}"), None).await;
            assert_eq!(listed(&page, "user_id"), seen, "{query}: {page}");
        }
        // Số người: chỉ nút trong nhánh, chỉ tính tài khoản key thấy.
        let page = shop.allows(&bound, "GET", "/memberships/counts?count=true", None).await;
        let counts = page["data"].as_array().unwrap();
        assert_eq!(listed(&page, "org_id"), BTreeSet::from([shop.a.as_uuid(), shop.a1.as_uuid()]));
        assert_eq!(page["pagination"]["total"], 2, "{page}");
        let direct = |unit: OrgId| {
            let row = counts.iter().find(|row| row["org_id"] == json!(unit.as_uuid())).unwrap();
            (row["direct"].as_u64().unwrap(), row["total"].as_u64().unwrap())
        };
        assert_eq!((direct(shop.a), direct(shop.a1)), ((5, 5), (1, 5)), "{page}");
        let page = shop.tool(&bound, "auth.count_memberships", json!({"limit": 1})).await.unwrap();
        let first = listed(&page, "org_id");
        let next = json!({"limit": 1, "cursor": page["pagination"]["next_cursor"]});
        let page = shop.tool(&bound, "auth.count_memberships", next).await.unwrap();
        let both: BTreeSet<Uuid> = first.union(&listed(&page, "org_id")).copied().collect();
        assert_eq!(both, BTreeSet::from([shop.a.as_uuid(), shop.a1.as_uuid()]));
        assert!(page["pagination"]["next_cursor"].is_null(), "{page}");
        let page = shop.allows(&bound, "GET", "/roles/counts?limit=100", None).await;
        let rows = page["data"].as_array().unwrap();
        let row = rows.iter().find(|row| row["role_id"] == json!(shop.label)).unwrap();
        assert_eq!(row["members"], 4, "{page}");

        for account in &shop.accounts {
            let id = account.id;
            let mut paths = vec![format!("/users/{id}/roles"), format!("/users/{id}/memberships")];
            if account.service {
                paths.push(format!("/service-accounts/{id}"));
                paths.push(format!("/service-accounts/{id}/api-keys"));
            }
            paths.push(format!("/users/{id}"));
            paths.push(format!("/users/{id}/phone"));
            paths.push(format!("/users/{id}/passkeys"));
            paths.push(format!("/users/{id}/identity-verification"));
            for path in paths {
                if account.inside {
                    shop.allows(&bound, "GET", &path, None).await;
                } else {
                    shop.refuses(&bound, "GET", &path, None, OUTSIDE).await;
                }
                shop.allows(&wide, "GET", &path, None).await;
            }
            for (name, input) in [
                ("auth.get_user", json!({"id": id})),
                ("auth.get_user_roles", json!({"id": id})),
                ("auth.get_user_memberships", json!({"user_id": id})),
                ("auth.get_user_phone", json!({"id": id})),
                ("auth.get_user_identity_verification", json!({"id": id})),
            ] {
                let answer = shop.tool(&bound, name, input).await;
                let code = answer.as_ref().err().map(String::as_str);
                let expected = (!account.inside).then_some(OUTSIDE.1);
                assert_eq!(code, expected, "{name} {}", account.name);
            }
        }

        // ID không có thật: đúng câu trả lời như người ngoài nhánh, key không dò được ai có thật.
        let nobody = Uuid::now_v7();
        for path in ["", "/roles", "/memberships", "/phone", "/identity-verification", "/passkeys"]
        {
            let path = format!("/users/{nobody}{path}");
            shop.refuses(&bound, "GET", &path, None, OUTSIDE).await;
        }
        shop.refuses(&bound, "GET", &format!("/service-accounts/{nobody}"), None, OUTSIDE).await;

        // Người dùng cuối, tài khoản khẩn cấp là của cả khách.
        let buyer = shop.buyer;
        for path in [
            "/end-users".to_owned(),
            format!("/end-users/{buyer}"),
            format!("/users/{buyer}/identity-verification"),
            "/emergency-accounts".to_owned(),
        ] {
            shop.refuses(&bound, "GET", &path, None, OUTSIDE).await;
            shop.allows(&wide, "GET", &path, None).await;
        }
        for (name, input) in [
            ("auth.list_end_users", json!({})),
            ("auth.get_end_user", json!({"id": buyer})),
            ("auth.list_emergency_accounts", json!({})),
        ] {
            assert_eq!(
                shop.tool(&bound, name, input.clone()).await.unwrap_err(),
                OUTSIDE.1,
                "{name}"
            );
            shop.tool(&wide, name, input).await.unwrap();
        }
        let page = shop.allows(&wide, "GET", "/users?limit=100", None).await;
        assert!(listed(&page, "id").is_superset(&shop.ids(|account| !account.service)), "{page}");
        // Key gắn nút gốc như key không gắn.
        let top = shop.key(Some(shop.root), &READ).await;
        assert_eq!(
            listed(&shop.allows(&top, "GET", "/users?limit=100", None).await, "id"),
            listed(&page, "id")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ghi_len_thu_cua_ca_khach_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let manage = [
            "auth.users.manage",
            "auth.users.read",
            "auth.end_users.manage",
            "auth.service_accounts.manage",
            "auth.roles.manage",
            "auth.roles.read",
            "auth.identity_verifications.manage",
            "auth.oidc.manage",
            "auth.support_access.revoke",
            "auth.support_access.read",
            "auth.support.grant",
            "auth.support.request",
        ];
        let bound = shop.key(Some(shop.a), &manage).await;
        let wide = shop.key(None, &manage).await;
        let buyer = shop.buyer;
        let label = json!({"name": "label", "description": "New text", "permissions": []});
        let unused = role(&shop.services, "unused", &[]).await;
        let cases = [
            ("PATCH", format!("/end-users/{buyer}"), json!({"name": "Renamed"})),
            ("PATCH", format!("/end-users/{buyer}"), json!({"disabled": true})),
            ("POST", "/users".to_owned(), json!({"email": "new@example.com", "name": "New"})),
            ("POST", "/service-accounts".to_owned(), json!({"name": "new-robot"})),
            ("POST", "/roles".to_owned(), json!({"name": "new-role", "permissions": []})),
            ("PUT", format!("/roles/{}", shop.label), label),
            (
                "PUT",
                format!("/roles/{}/activation", shop.label),
                json!({"max_minutes": 60, "requires_approval": false}),
            ),
            ("DELETE", format!("/roles/{}/activation", shop.label), Value::Null),
            ("DELETE", format!("/roles/{unused}"), Value::Null),
        ];
        for (method, path, body) in cases {
            let body = Some(body).filter(|body| !body.is_null());
            shop.refuses(&bound, method, &path, body.clone(), OUTSIDE).await;
            shop.allows(&wide, method, &path, body).await;
        }
        for (name, input) in [
            ("auth.update_end_user", json!({"id": buyer, "name": "Again"})),
            ("auth.create_service_account", json!({"name": "mcp-robot"})),
            ("auth.create_role", json!({"name": "mcp-role", "permissions": []})),
            ("auth.replace_role", json!({"id": shop.label, "name": "label", "permissions": []})),
            ("auth.delete_role", json!({"id": role(&shop.services, "spare", &[]).await})),
        ] {
            assert_eq!(
                shop.tool(&bound, name, input.clone()).await.unwrap_err(),
                OUTSIDE.1,
                "{name}"
            );
            shop.tool(&wide, name, input).await.unwrap();
        }
        // Từ chối trước khi tra bản ghi: key không gắn đơn vị thì mới biết là không có.
        let none = Uuid::now_v7();
        let shop_id = shop.services.tenant.id().as_uuid();
        for path in [
            format!("/oidc-providers/{none}"),
            format!("/support-access/{none}"),
            format!("/support-grants/{none}?tenant_id={shop_id}"),
        ] {
            shop.refuses(&bound, "DELETE", &path, None, OUTSIDE).await;
            let (status, (), answer) = shop.send(&wide, "DELETE", &path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {answer}");
        }
        // Quyền hỗ trợ (khách mặc định là khách nền tảng): cấp, xin, xem đều là việc trên cả khách.
        for path in ["/support-access", "/support-access/mode", "/support-grants", "/support-requests"] {
            shop.refuses(&bound, "GET", path, None, OUTSIDE).await;
            shop.allows(&wide, "GET", path, None).await;
        }
        let grant = json!({
            "tenant_id": shop_id, "staff_user_id": shop.id("in-b"), "role_id": shop.label,
            "basis": "support", "reason": "The customer asked for help with their accounts", "hours": 2,
        });
        shop.refuses(&bound, "POST", "/support-grants", Some(grant), OUTSIDE).await;
        let ask = json!({
            "tenant_id": shop_id, "role_id": shop.label, "scope": "read", "hours": 2, "ticket_reference": "T-1",
            "reason": "The customer asked for help with their accounts",
        });
        shop.refuses(&bound, "POST", "/support-requests", Some(ask), OUTSIDE).await;
        for path in [
            format!("/support-grants/{none}/disclose?tenant_id={shop_id}"),
            format!("/support-requests/{none}/cancel"),
        ] {
            shop.refuses(&bound, "POST", &path, None, OUTSIDE).await;
        }
    })
    .await
    .unwrap();
}

/// Gán role: key gắn A không kéo được người của nhánh khác, của cả khách, hay chưa ở đơn vị nào vào nhánh mình để rồi quản họ.
#[tokio::test]
async fn gan_role_chi_cho_tai_khoan_trong_nhanh() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let permissions = ["auth.users.manage", "auth.users.read", "auth.roles.manage"];
        let bound = shop.key(Some(shop.a), &permissions).await;
        let wide = shop.key(None, &permissions).await;
        let into_a = |id: Uuid| {
            // Giữ mọi thứ đang có, chỉ thêm A1: phần thêm nằm trong nhánh nên "chỉ cấp cái mình có" không chặn.
            let mut units = vec![(shop.a, shop.label), (shop.a1, shop.label)];
            if id == shop.id("in-b") {
                units = vec![(shop.a, shop.label), (shop.b, shop.label)];
            }
            let units: Vec<Value> = units
                .into_iter()
                .map(|(org, role)| json!({"org_id": org.as_uuid(), "role_ids": [role]}))
                .collect();
            units
        };
        for name in ["nowhere", "robot-new", "in-b"] {
            let id = shop.id(name);
            let input = json!({"user_id": id, "memberships": into_a(id)});
            let answer = shop.tool(&bound, "auth.set_memberships", input).await;
            assert_eq!(answer.unwrap_err(), STRONGER.1, "{name}");
            let body = Some(json!({"memberships": into_a(id)}));
            let path = format!("/users/{id}/memberships");
            shop.refuses(&bound, "PUT", &path, body.clone(), STRONGER).await;
            shop.refuses(
                &bound,
                "PATCH",
                &format!("/users/{id}"),
                Some(json!({"name": "X"})),
                STRONGER,
            )
            .await;
            shop.allows(&wide, "PUT", &path, body).await;
        }
        for name in ["in-a", "robot-a"] {
            let id = shop.id(name);
            let body = Some(json!({"memberships": into_a(id)}));
            shop.allows(&bound, "PUT", &format!("/users/{id}/memberships"), body).await;
        }
        // Đường role ở nút gốc: không đổi gì cũng là ghi lên tài khoản đó.
        let path = |name: &str| format!("/users/{}/roles", shop.id(name));
        let none = || Some(json!({"role_ids": []}));
        shop.refuses(&bound, "PUT", &path("in-a-b"), none(), STRONGER).await;
        let input = json!({"user_id": shop.id("in-a-b"), "role_ids": []});
        assert_eq!(shop.tool(&bound, "auth.set_user_roles", input).await.unwrap_err(), STRONGER.1);
        shop.allows(&bound, "PUT", &path("in-a"), none()).await;
        shop.allows(&wide, "PUT", &path("in-a-b"), none()).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn key_cua_nguoi_ngoai_nhanh_khong_thay_khong_thu_hoi_duoc() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let permissions = ["auth.api_keys.manage", "auth.oauth_grants.read"];
        let bound = shop.key(Some(shop.a), &permissions).await;
        let wide = shop.key(None, &permissions).await;
        let inside = key_of(&shop, shop.id("in-a")).await;
        let outside = key_of(&shop, shop.id("in-a-b")).await;
        let end_user = key_of(&shop, shop.buyer).await;
        let page = shop.allows(&bound, "GET", "/all-api-keys?limit=100", None).await;
        assert_eq!(listed(&page, "id"), BTreeSet::from([inside]), "{page}");
        let page = shop.tool(&bound, "auth.list_all_api_keys", json!({})).await.unwrap();
        assert_eq!(listed(&page, "id"), BTreeSet::from([inside]), "{page}");
        let page = shop.allows(&wide, "GET", "/all-api-keys?limit=100", None).await;
        assert!(listed(&page, "id").is_superset(&BTreeSet::from([inside, outside, end_user])));

        shop.refuses(&bound, "DELETE", &format!("/all-api-keys/{outside}"), None, STRONGER).await;
        for id in [end_user, Uuid::now_v7()] {
            shop.refuses(&bound, "DELETE", &format!("/all-api-keys/{id}"), None, STRONGER).await;
            let input = json!({"id": id});
            let answer = shop.tool(&bound, "auth.revoke_any_api_key", input).await;
            assert_eq!(answer.unwrap_err(), STRONGER.1);
        }
        shop.allows(&bound, "DELETE", &format!("/all-api-keys/{inside}"), None).await;
        for id in [outside, end_user] {
            shop.allows(&wide, "DELETE", &format!("/all-api-keys/{id}"), None).await;
        }
    })
    .await
    .unwrap();
}

/// Một key không quyền của `owner`, ghi thẳng dòng: người không role (người dùng cuối cũng vậy) không tự tạo được qua API.
async fn key_of(shop: &Shop, owner: Uuid) -> Uuid {
    let tenant = &shop.services.tenant;
    let template = tenant
        .db()
        .read_latest()
        .find::<crate::api_key::entity::KeyRow>()
        .limit(1)
        .one()
        .await
        .unwrap()
        .unwrap();
    let id = Uuid::now_v7();
    let mut row = template;
    row.id = id;
    row.user_id = owner;
    row.key_hash = format!("{:0>64}", id.simple());
    row.org_id = None;
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
    id
}

/// Bản đọc đứng yên trước khi mọi thứ dưới đây đổi: mỗi quyết định phải theo bản vừa commit.
#[tokio::test]
async fn quyet_theo_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let permissions = ["auth.users.read", "auth.api_keys.manage", "auth.roles.manage"];
        let bound = shop.key(Some(shop.a), &permissions).await;
        let key = key_of(&shop, shop.id("in-a")).await;
        test.freeze_reads(shop.app.database()).await.unwrap();

        // `in-a` rời nhánh, và một key của người dùng cuối vừa có.
        let tenant = &shop.services.tenant;
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<UserRoleRow>()
            .set(UserRoleRow::ORG_ID, Some(shop.b.as_uuid()))
            .filter(UserRoleRow::USER_ID.eq(shop.id("in-a")))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let fresh = key_of(&shop, shop.buyer).await;
        let moved = shop.id("in-a");
        shop.refuses(&bound, "GET", &format!("/users/{moved}/roles"), None, OUTSIDE).await;
        shop.refuses(&bound, "DELETE", &format!("/all-api-keys/{key}"), None, STRONGER).await;
        shop.refuses(&bound, "DELETE", &format!("/all-api-keys/{fresh}"), None, STRONGER).await;
        let body = Some(json!({"memberships": []}));
        shop.refuses(&bound, "PUT", &format!("/users/{moved}/memberships"), body, STRONGER).await;
        shop.allows(&shop.session, "DELETE", &format!("/all-api-keys/{fresh}"), None).await;

        // Tạo, sửa role: câu trả lời là bản vừa ghi, phiên bản trong đó dùng tiếp được.
        let body = json!({"name": "late", "description": "one", "permissions": ["notes.read"]});
        let made = shop.allows(&shop.session, "POST", "/roles", Some(body)).await;
        assert_eq!(made["data"]["description"], "one", "{made}");
        let path = format!("/roles/{}", made["data"]["id"].as_str().unwrap());
        let mut version = made["data"]["updated_at"].as_str().unwrap().to_owned();
        for text in ["two", "three"] {
            let input = json!({
                "id": made["data"]["id"], "name": "late", "description": text,
                "permissions": ["notes.write"], "version": version,
            });
            let saved = shop.tool(&shop.session, "auth.replace_role", input).await.unwrap();
            assert_eq!(saved["data"]["description"], text, "{saved}");
            assert_eq!(saved["data"]["permissions"], json!(["notes.write"]), "{saved}");
            version = saved["data"]["updated_at"].as_str().unwrap().to_owned();
        }
        let body = json!({"name": "late", "description": "four", "permissions": []});
        let saved = shop.allows(&shop.session, "PUT", &path, Some(body)).await;
        assert_eq!(saved["data"]["description"], "four", "{saved}");
    })
    .await
    .unwrap();
}

/// Đánh dấu tài khoản khẩn cấp là việc chỉ người trong phiên làm được: agent bị từ chối ngay, không nhận một yêu cầu
/// chờ duyệt mà duyệt xong lệnh vẫn hỏng.
#[tokio::test]
async fn agent_khong_xin_duyet_viec_chi_nguoi_lam_duoc() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let body = json!({
            "name": "agent", "kind": "agent", "current_password": PASSWORD,
            "permissions": ["auth.users.manage", "auth.users.read"],
        });
        let made = shop.allows(&shop.session, "POST", "/api-keys", Some(body)).await;
        let agent = format!("Bearer {}", made["data"]["key"].as_str().unwrap());
        let session_only = (StatusCode::FORBIDDEN, "auth.session_required");
        let path = format!("/users/{}/emergency", shop.id("in-root"));
        for method in ["PUT", "DELETE"] {
            shop.refuses(&agent, method, &path, None, session_only).await;
        }
        // Lệnh rủi ro mà người duyệt được vẫn chờ duyệt.
        let path = format!("/users/{}", shop.id("in-root"));
        let ask = (StatusCode::PRECONDITION_REQUIRED, "kernel.approval_version_required");
        shop.refuses(&agent, "DELETE", &path, None, ask).await;
    })
    .await
    .unwrap();
}

/// Ghi lên tài khoản ngoài nhánh: một lời từ chối cho mọi trường hợp — người, tài khoản dịch vụ, người dùng cuối, ID không có
/// thật, phiên bản sai — nên key không dò được ID nào là ai.
#[tokio::test]
async fn ghi_len_tai_khoan_ngoai_nhanh_tra_loi_nhu_nhau() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let permissions = [
            "auth.users.manage",
            "auth.users.read",
            "auth.roles.manage",
            "auth.passkeys.manage",
            "auth.service_accounts.manage",
            "auth.identity_verifications.manage",
        ];
        let bound = shop.key(Some(shop.a), &permissions).await;
        // Một `ETag` đọc được nhưng của bản ghi khác.
        let path = format!("/users/{}", shop.id("in-a"));
        let (_, headers, _) = call(&shop.app, "GET", &path, Some(&shop.session), None).await;
        let stale = headers["etag"].to_owned();
        let mut targets: Vec<Uuid> = shop.ids(|account| !account.inside).into_iter().collect();
        targets.extend([shop.buyer, Uuid::now_v7()]);
        for id in targets {
            let none = json!({"role_ids": []});
            for (method, path, body) in [
                ("PATCH", format!("/users/{id}"), json!({"name": "X"})),
                ("DELETE", format!("/users/{id}"), Value::Null),
                ("DELETE", format!("/users/{id}/sessions"), Value::Null),
                ("DELETE", format!("/users/{id}/passkeys"), Value::Null),
                ("DELETE", format!("/users/{id}/phone"), Value::Null),
                ("PUT", format!("/users/{id}/phone"), json!({"phone": "+84901234567"})),
                ("DELETE", format!("/users/{id}/identity-verification"), Value::Null),
                ("PUT", format!("/users/{id}/roles"), none),
                ("PUT", format!("/users/{id}/memberships"), json!({"memberships": []})),
                ("PATCH", format!("/service-accounts/{id}"), json!({"name": "X"})),
                ("DELETE", format!("/service-accounts/{id}"), Value::Null),
            ] {
                let body = Some(body).filter(|body| !body.is_null());
                // Phiên bản sai không được trả lời khác (412) cho ID có thật.
                let headers = [("authorization", bound.as_str()), ("if-match", stale.as_str())];
                let (status, _, answer) =
                    call_with(&shop.app, method, &path, &headers, body.clone()).await;
                assert_eq!(answer["code"], STRONGER.1, "{status} {method} {path}: {answer}");
                shop.refuses(&bound, method, &path, body, STRONGER).await;
            }
            for (name, input) in [
                ("auth.update_user", json!({"id": id, "name": "X"})),
                ("auth.set_user_roles", json!({"user_id": id, "role_ids": []})),
                ("auth.set_memberships", json!({"user_id": id, "memberships": []})),
                ("auth.update_service_account", json!({"id": id, "name": "X"})),
                ("auth.remove_user_identity_verification", json!({"id": id})),
            ] {
                let answer = shop.tool(&bound, name, input).await;
                assert_eq!(answer.unwrap_err(), STRONGER.1, "{name}");
            }
        }
    })
    .await
    .unwrap();
}

/// Nhãn tên trong yêu cầu duyệt: agent gắn đơn vị tự nêu `user_id` nào cũng được, nên chỉ thấy tên người trong nhánh.
#[tokio::test]
async fn nhan_trong_yeu_cau_duyet_chi_neu_nguoi_trong_nhanh() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let agent = async |unit: Option<OrgId>| {
            let body = json!({
                "name": "agent", "kind": "agent", "current_password": PASSWORD,
                "org_id": unit.map(|unit| unit.as_uuid()),
                "permissions": [
                    "auth.service_accounts.manage", "auth.service_accounts.read", "auth.users.read",
                    "auth.end_users.read", "auth.read_personal",
                ],
            });
            let made = shop.allows(&shop.session, "POST", "/api-keys", Some(body)).await;
            format!("Bearer {}", made["data"]["key"].as_str().unwrap())
        };
        let (bound, wide) = (agent(Some(shop.a)).await, agent(None).await);
        let mut asked: Vec<Uuid> = shop.accounts.iter().map(|account| account.id).collect();
        asked.push(shop.buyer);
        let everyone: BTreeSet<Uuid> = asked.iter().copied().collect();
        asked.push(Uuid::now_v7());
        for (who, seen) in [(&bound, shop.ids(|account| account.inside)), (&wide, everyone)] {
            let body = json!({"name": "x", "user_ids": asked});
            let (status, (), made) = shop.send(who, "POST", "/service-accounts", Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{made}");
            let path = format!("/api/v1/kernel/approvals/{}", made["data"]["id"].as_str().unwrap());
            let shown =
                shop.app.get(&path).header("authorization", who).send().await.unwrap().json();
            let details = shown["data"]["details"]["fields"].as_array().unwrap();
            let field = details.iter().find(|field| field["labels"].is_object());
            let labels = field.unwrap_or_else(|| panic!("{shown}"))["labels"].as_object().unwrap();
            let named: BTreeSet<Uuid> = labels.keys().map(|id| id.parse().unwrap()).collect();
            assert_eq!(named, seen, "{shown}");
        }
    })
    .await
    .unwrap();
}

/// Tài khoản vừa tạo mà bản sao chưa thấy: lệnh quản trị trên nó không trả "không có người này".
#[tokio::test]
async fn quan_tai_khoan_vua_tao_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        test.freeze_reads(shop.app.database()).await.unwrap();
        let tenant = &shop.services.tenant;
        let new =
            shop.services.users.create(tenant, Actor::system(), person("late")).await.unwrap().id;
        for path in ["passkeys", "mfa"] {
            shop.allows(&shop.session, "DELETE", &format!("/users/{new}/{path}"), None).await;
        }
        let body = Some(json!({"phone": "+84901234567"}));
        shop.allows(&shop.session, "PUT", &format!("/users/{new}/phone"), body).await;
        let path = format!("/users/{new}/email/verification");
        let (status, (), answer) = shop.send(&shop.session, "POST", &path, None).await;
        assert_ne!(status, StatusCode::NOT_FOUND, "{answer}");
    })
    .await
    .unwrap();
}
