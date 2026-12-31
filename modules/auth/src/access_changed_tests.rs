//! Quyền đổi giữa lúc kiểm và lúc ghi, với người gọi trong phiên hay bằng API key không gắn đơn vị: mọi lệnh trên tài khoản người
//! khác và mọi lệnh trao quyền xét lại trong transaction ghi. Tài khoản kia vừa được thêm quyền người gọi không có:
//! `auth.target_has_more_permissions`; chính người gọi vừa bị rút quyền: `auth.access_changed`. Không lệnh nào đổi gì. Cả SQLite
//! và Postgres.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::event::Actor;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::role::RoleInput;
use crate::role::entity::UserRoleRow;
use crate::testing::{Services, passkey, person};
use crate::user::lock_row_in;

const STRONGER: (StatusCode, Option<&str>) =
    (StatusCode::FORBIDDEN, Some("auth.target_has_more_permissions"));
const CHANGED: (StatusCode, Option<&str>) = (StatusCode::CONFLICT, Some("auth.access_changed"));

/// Mọi permission các lệnh dưới đây cần; không có `auth.oidc.read`.
const MANAGES: [&str; 8] = [
    "auth.users.manage",
    "auth.users.read",
    "auth.roles.manage",
    "auth.roles.read",
    "auth.passkeys.manage",
    "auth.identity_verifications.manage",
    "auth.api_keys.manage",
    "auth.service_accounts.manage",
];

struct Office {
    app: TestApp,
    services: Services,
    /// Người quản lý (role [`MANAGES`]) và phiên của họ.
    manager: Uuid,
    session: String,
    /// Tài khoản bị tác động, đang không có quyền nào.
    bob: Uuid,
    /// Role có quyền người quản lý không có; role trống; role trống để sửa, xoá.
    strong: Uuid,
    plain: Uuid,
    spare: Uuid,
}

async fn role(services: &Services, name: &str, permissions: &[&str]) -> Uuid {
    let input = RoleInput {
        name: name.to_owned(),
        description: String::new(),
        permissions: permissions.iter().map(|name| (*name).to_owned()).collect(),
        grants: Vec::new(),
        denies: Vec::new(),
        requires_mfa: false,
    };
    services.roles.create(&services.tenant, Actor::system(), input).await.unwrap().id
}

impl Office {
    async fn open(test: &TestDatabase) -> Office {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let manages = role(&services, "manages", &MANAGES).await;
        let strong = role(&services, "strong", &["auth.oidc.read"]).await;
        let plain = role(&services, "plain", &[]).await;
        let spare = role(&services, "spare", &[]).await;
        let manager = person(&services, &tenant, "manager@example.com").await;
        let bob = person(&services, &tenant, "bob@example.com").await;
        let roles = vec![manages];
        services.roles.set_user_roles(&tenant, Actor::system(), manager, roles).await.unwrap();
        let session = bearer(&app, "manager@example.com", PASSWORD).await;
        Office { app, services, manager, session, bob, strong, plain, spare }
    }

    async fn give(&self, write: &TenantTx, user: Uuid, role_id: Uuid) {
        let tenant = &self.services.tenant;
        let row = UserRoleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            role_id,
            org_id: Some(tenant.id().as_uuid()),
            created_at: Timestamp::now(),
            conditions: None,
            eligible: false,
        };
        write.insert(row).exec().await.unwrap();
    }

    /// Lệnh trên tài khoản của `bob`, qua REST: method, đường dẫn, thân.
    async fn on_account(&self) -> Vec<(&'static str, String, Option<Value>)> {
        let tenant = &self.services.tenant;
        let key = passkey(tenant, self.bob).await;
        let user = format!("/users/{}", self.bob);
        let api_key = self.api_key().await;
        vec![
            ("PATCH", user.clone(), Some(json!({"name": "Renamed"}))),
            ("PATCH", user.clone(), Some(json!({"disabled": true}))),
            ("DELETE", user.clone(), None),
            ("DELETE", format!("{user}/sessions"), None),
            ("PUT", format!("{user}/phone"), Some(json!({"phone": "+84907654321"}))),
            ("DELETE", format!("{user}/phone"), None),
            ("DELETE", format!("{user}/mfa"), None),
            ("DELETE", format!("{user}/passkeys/{key}"), None),
            ("DELETE", format!("{user}/passkeys"), None),
            ("DELETE", format!("{user}/identity-verification"), None),
            ("POST", format!("{user}/email/verification"), None),
            ("DELETE", format!("/all-api-keys/{api_key}"), None),
        ]
    }

    /// API key của `bob`.
    async fn api_key(&self) -> String {
        let bob = bearer(&self.app, "bob@example.com", PASSWORD).await;
        let readable = role(&self.services, "readable", &["auth.users.read"]).await;
        let given = self.services.tenant.db().begin_write().await.unwrap();
        self.give(&given, self.bob, readable).await;
        given.commit().await.unwrap();
        let body = json!({
            "name": "ci", "current_password": PASSWORD, "permissions": ["auth.users.read"],
        });
        let (status, _, made) = call(&self.app, "POST", "/api-keys", Some(&bob), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        made["data"]["id"].as_str().unwrap().to_owned()
    }

    async fn unchanged(&self) {
        let tenant = &self.services.tenant;
        let bob = self.services.users.get_latest(tenant, self.bob).await.unwrap().unwrap();
        assert!(bob.is_active() && bob.name == "bob@example.com", "{bob:?}");
        let keys = crate::passkey::entity::PasskeyRow::USER_ID.eq(self.bob);
        let read = tenant.db().read_latest();
        let kept = read.find::<crate::passkey::entity::PasskeyRow>().filter(keys).count().await;
        assert_eq!(kept.unwrap(), 1);
    }
}

fn outcome(
    answer: &(StatusCode, crate::http::test_support::Headers, Value),
) -> (StatusCode, Option<&str>) {
    (answer.0, answer.2["code"].as_str())
}

/// Tài khoản kia được gán role mạnh hơn trong lúc lệnh đang chạy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tai_khoan_duoc_them_quyen_giua_chung() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let tenant = &office.services.tenant;
        let mut missed = Vec::new();
        for (method, path, body) in office.on_account().await {
            let write = tenant.db().begin_write().await.unwrap();
            lock_row_in(&write, office.bob).await.unwrap();
            office.give(&write, office.bob, office.strong).await;
            let commit = async { write.commit().await.unwrap() };
            let command = call(&office.app, method, &path, Some(&office.session), body);
            let answer = test.while_held(office.app.database(), command, commit).await.unwrap();
            if outcome(&answer) != STRONGER {
                missed.push(format!("{method} {path}: {} {}", answer.0, answer.2));
            }
            let write = tenant.db().begin_write().await.unwrap();
            write
                .delete::<UserRoleRow>()
                .filter(UserRoleRow::USER_ID.eq(office.bob))
                .filter(UserRoleRow::ROLE_ID.eq(office.strong))
                .exec()
                .await
                .unwrap();
            write.commit().await.unwrap();
        }
        assert!(missed.is_empty(), "{missed:#?}");
        office.unchanged().await;
    })
    .await
    .unwrap();
}

/// Người gọi bị rút role trong lúc lệnh đang chạy: lệnh trên tài khoản, và lệnh trao quyền (gán role, membership, sửa / xoá role).
/// Có lại role thì đúng các lệnh đó làm được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nguoi_goi_bi_rut_quyen_giua_chung() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let tenant = &office.services.tenant;
        let root = tenant.id().as_uuid();
        let user = format!("/users/{}", office.bob);
        let memberships = json!({"memberships": [{"org_id": root, "role_ids": [office.plain]}]});
        let renamed = json!({"name": "spare", "description": "New", "permissions": []});
        let spare = format!("/roles/{}", office.spare);
        let mut cases = office.on_account().await;
        let robot = json!({"name": "robot"});
        let session = Some(office.session.as_str());
        let made = call(&office.app, "POST", "/service-accounts", session, Some(robot)).await;
        assert_eq!(made.0, StatusCode::CREATED, "{}", made.2);
        let robot: Uuid = made.2["data"]["id"].as_str().unwrap().parse().unwrap();
        let readable = role(&office.services, "robots", &["auth.users.read"]).await;
        let roles = vec![readable];
        let given = office.services.roles.set_user_roles(tenant, Actor::system(), robot, roles);
        given.await.unwrap();
        let key = json!({
            "name": "ci", "current_password": PASSWORD, "permissions": ["auth.users.read"],
        });
        cases.extend([
            ("POST", format!("/service-accounts/{robot}/api-keys"), Some(key)),
            ("PUT", format!("{user}/roles"), Some(json!({"role_ids": [office.plain]}))),
            ("PUT", format!("{user}/memberships"), Some(memberships)),
            ("PUT", spare.clone(), Some(renamed)),
            ("DELETE", spare, None),
        ]);
        let mut missed = Vec::new();
        for (method, path, body) in &cases {
            let write = tenant.db().begin_write().await.unwrap();
            lock_row_in(&write, office.bob).await.unwrap();
            crate::role::lock_admin_roles(&write).await.unwrap();
            let mine = write.find::<UserRoleRow>().filter(UserRoleRow::USER_ID.eq(office.manager));
            let mine = mine.one().await.unwrap().unwrap();
            let taken = write.delete::<UserRoleRow>().filter(UserRoleRow::ID.eq(mine.id));
            taken.exec().await.unwrap();
            let commit = async { write.commit().await.unwrap() };
            let command = call(&office.app, method, path, Some(&office.session), body.clone());
            let answer = test.while_held(office.app.database(), command, commit).await.unwrap();
            if outcome(&answer) != CHANGED {
                missed.push(format!("{method} {path}: {} {}", answer.0, answer.2));
            }
            let write = tenant.db().begin_write().await.unwrap();
            write.insert(mine).exec().await.unwrap();
            write.commit().await.unwrap();
        }
        assert!(missed.is_empty(), "{missed:#?}");
        office.unchanged().await;
        // Xoá tài khoản để sau cùng.
        cases.retain(|(method, path, _)| !(*method == "DELETE" && *path == user));
        cases.push(("DELETE", user, None));
        for (method, path, body) in cases {
            let answer = call(&office.app, method, &path, Some(&office.session), body).await;
            assert!(answer.0.is_success(), "{method} {path}: {} {}", answer.0, answer.2);
        }
    })
    .await
    .unwrap();
}

/// Tự thu hồi key của mình qua đường quản trị, trong phiên: quyền của chính mình không phải so với mình, kể cả khi mình đủ điều
/// kiện kích hoạt một role mạnh hơn.
#[tokio::test]
async fn tu_thu_hoi_key_cua_minh_khi_du_dieu_kien_role_manh_hon() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let body = json!({
            "name": "mine", "current_password": PASSWORD, "permissions": ["auth.users.read"],
        });
        let session = Some(office.session.as_str());
        let (status, _, made) = call(&office.app, "POST", "/api-keys", session, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let write = office.services.tenant.db().begin_write().await.unwrap();
        office.give(&write, office.manager, office.strong).await;
        let eligible = write.update::<UserRoleRow>().set(UserRoleRow::ELIGIBLE, true);
        let eligible = eligible.filter(UserRoleRow::ROLE_ID.eq(office.strong));
        assert_eq!(eligible.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
        let path = format!("/all-api-keys/{}", made["data"]["id"].as_str().unwrap());
        let (status, _, answer) = call(&office.app, "DELETE", &path, session, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    })
    .await
    .unwrap();
}

/// Không ai rút quyền của người gọi thì không lệnh nào bị từ chối nhầm, với mọi loại credential thật qua đúng bộ xác thực: phiên,
/// API key (người, agent; ít quyền hơn chủ), key của tài khoản dịch vụ; chủ key còn có membership kèm điều kiện
/// đang không thoả và role chỉ đủ điều kiện kích hoạt. REST và MCP. (Key gắn đơn vị: `key_branch_tests.rs`; token OAuth: `oauth/tests/grant_tools.rs`.)
#[tokio::test]
async fn nguoi_goi_con_du_quyen_thi_khong_bi_tu_choi_nham() {
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let (app, tenant) = (&office.app, &office.services.tenant);
        let session = Some(office.session.as_str());
        let robot = json!({"name": "robot"});
        let made = call(app, "POST", "/service-accounts", session, Some(robot)).await;
        let robot: Uuid = made.2["data"]["id"].as_str().unwrap().parse().unwrap();
        let editor = role(&office.services, "editor", &["auth.users.manage"]).await;
        let given =
            office.services.roles.set_user_roles(tenant, Actor::system(), robot, vec![editor]);
        given.await.unwrap();
        let root = tenant.id().as_uuid();
        let key = async |path: &str, kind: &str, unit: Option<Uuid>| {
            let mut body = json!({
                "name": kind, "org_id": unit, "current_password": PASSWORD,
                "permissions": ["auth.users.manage"],
            });
            if kind != "service" {
                body["kind"] = json!(kind);
            }
            let (status, _, made) = call(app, "POST", path, session, Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{made}");
            format!("Bearer {}", made["data"]["key"].as_str().unwrap())
        };
        let callers = [
            ("session", office.session.clone()),
            ("human key", key("/api-keys", "human", None).await),
            ("agent key", key("/api-keys", "agent", None).await),
            ("key of the root unit", key("/api-keys", "agent", Some(root)).await),
            (
                "service account",
                key(&format!("/service-accounts/{robot}/api-keys"), "service", None).await,
            ),
        ];
        let write = tenant.db().begin_write().await.unwrap();
        office.give(&write, office.manager, office.strong).await;
        office.give(&write, office.manager, office.spare).await;
        let conditions = r#"{"allowed_ips":["203.0.113.0/24"]}"#.to_owned();
        let conditional =
            write.update::<UserRoleRow>().set(UserRoleRow::CONDITIONS, Some(conditions));
        conditional.filter(UserRoleRow::ROLE_ID.eq(office.strong)).exec().await.unwrap();
        let eligible = write.update::<UserRoleRow>().set(UserRoleRow::ELIGIBLE, true);
        eligible.filter(UserRoleRow::ROLE_ID.eq(office.spare)).exec().await.unwrap();
        write.commit().await.unwrap();
        for (name, bearer) in callers {
            let path = format!("/users/{}", office.bob);
            let body = Some(json!({"name": name}));
            let (status, _, answer) = call(app, "PATCH", &path, Some(&bearer), body).await;
            assert_eq!(status, StatusCode::OK, "{name}: {answer}");
            let client = app.mcp(bearer.trim_start_matches("Bearer ")).await.unwrap();
            let input = json!({"id": office.bob, "name": format!("{name} by MCP")});
            let answer = client.call_tool(tool("auth.update_user", input)).await.unwrap();
            client.cancel().await.unwrap();
            assert_ne!(answer.is_error, Some(true), "{name}: {answer:?}");
        }
    })
    .await
    .unwrap();
}

/// Hai lệnh cùng thu hồi một key: một lệnh làm được, lệnh kia thấy key không còn; đúng một sự kiện. Test giữ dòng của chủ key.
/// Postgres: chỉ nhả khi cả hai lệnh đã đọc thấy key và cùng chờ khoá đó, nên lệnh tới sau chỉ biết key không còn nhờ chính câu
/// xoá. SQLite: mỗi lúc một bên ghi, không có chỗ tranh đó để ép; nhả khi có lệnh đã chờ ghi, lệnh sau đọc lại từ đầu.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_cung_thu_hoi_mot_key_ghi_mot_su_kien() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let office = Office::open(test).await;
        let path = format!("/all-api-keys/{}", office.api_key().await);
        let session = Some(office.session.as_str());
        let held = office.services.tenant.db().begin_write().await.unwrap();
        lock_row_in(&held, office.bob).await.unwrap();
        let commands = async {
            tokio::join!(
                call(&office.app, "DELETE", &path, session, None),
                call(&office.app, "DELETE", &path, session, None),
            )
        };
        let database = office.app.database();
        let (first, second) = if test.backend() == DatabaseBackend::Postgres {
            // Chờ đủ HAI lệnh rồi mới nhả (`while_held` nhả ngay khi có một lệnh chờ).
            let release = async {
                test.until_waiting(database, 2).await.unwrap();
                held.commit().await.unwrap();
            };
            tokio::join!(commands, release).0
        } else {
            let release = async { held.commit().await.unwrap() };
            test.while_held(database, commands, release).await.unwrap()
        };
        let mut answers = [first.0, second.0];
        answers.sort();
        assert_eq!(answers, [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND]);
        let sql = "SELECT id FROM auth_events \
                   WHERE tenant_id = :tenant AND name = 'auth.api_key_revoked'";
        let read = office.services.tenant.db().read_latest();
        assert_eq!(read.sql(sql).all::<(Uuid,)>().await.unwrap().len(), 1);
    })
    .await
    .unwrap();
}
