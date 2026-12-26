//! Tách / gộp trên chương trình có mọi module (tiếp): gộp khách không bao giờ mở rộng quyền, nơi nhận dữ liệu hay cách
//! đăng nhập của khách nhận. Thứ có hiệu lực cho cả khách bị gộp thì sau khi gộp chỉ có hiệu lực trong nhánh mới của nó;
//! không thu hẹp được thì không sang, và kế hoạch nói rõ.

use super::one_row::{insert, values};
use super::settings::branch;
use super::*;
use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::tenancy::OrgId;

pub(super) const PASSWORD: &str = "a long enough password";

/// Hai khách của một bài: `a` ở `main` (gốc `root`), nhánh North đã tách thành `a-north` ở `spare` (khách và nút gốc
/// cùng ID `n`).
pub(super) struct Pair {
    pub(super) app: TestApp,
    pub(super) main: Database,
    pub(super) root: Uuid,
    pub(super) spare: Database,
    pub(super) n: Uuid,
}

fn row_of(tenant: Uuid) -> (Uuid, Vec<(&'static str, sea_orm::Value)>) {
    let id = Uuid::now_v7();
    (id, vec![("tenant_id", tenant.into()), ("id", id.into())])
}

pub(super) async fn role(
    database: &Database,
    tenant: Uuid,
    name: &str,
    grants: &[(&str, &str)],
) -> Uuid {
    let (id, mut row) = row_of(tenant);
    let now = Timestamp::now();
    row.extend([
        ("name", name.into()),
        ("description", "".into()),
        ("all_permissions", false.into()),
        ("requires_mfa", false.into()),
        ("created_at", now.into()),
        ("updated_at", now.into()),
    ]);
    insert(database, "auth_role", row).await;
    for (permission, scope) in grants {
        grant(database, tenant, id, permission, scope).await;
    }
    id
}

async fn grant(database: &Database, tenant: Uuid, role: Uuid, permission: &str, scope: &str) {
    rule(database, tenant, role, permission, (scope, "allow")).await;
}

pub(super) async fn ban(database: &Database, tenant: Uuid, role: Uuid, permission: &str) {
    rule(database, tenant, role, permission, ("tenant", "deny")).await;
}

async fn rule(database: &Database, tenant: Uuid, role: Uuid, permission: &str, how: (&str, &str)) {
    let (_, mut row) = row_of(tenant);
    row.extend([
        ("role_id", role.into()),
        ("permission", permission.into()),
        ("scope", how.0.into()),
        ("effect", how.1.into()),
    ]);
    insert(database, "auth_role_permission", row).await;
}

pub(super) async fn member(database: &Database, tenant: Uuid, user: Uuid, role: Uuid, org: Uuid) {
    let (_, mut row) = row_of(tenant);
    row.extend([
        ("user_id", user.into()),
        ("role_id", role.into()),
        ("org_id", org.into()),
        ("eligible", false.into()),
        ("created_at", Timestamp::now().into()),
    ]);
    insert(database, "auth_user_role", row).await;
}

pub(super) async fn account(app: &TestApp, slug: &str, name: &str) -> Uuid {
    let tenant = tenant(app, slug).await;
    let account = NewAccount::new(format!("{name}@example.com"), name)
        .password(Some(PASSWORD.to_owned()))
        .admin(name == "chief");
    app.api::<dyn Accounts>().unwrap().create(&tenant, account).await.unwrap().id
}

/// Tài khoản mang đúng ID của một principal cấp sẵn (`principal_in`): `privacy` dọn dữ liệu của người không có tài khoản.
pub(super) async fn account_of(database: &Database, tenant: Uuid, id: Uuid, name: &str) {
    let now = Timestamp::now();
    let row = vec![
        ("tenant_id", tenant.into()),
        ("id", id.into()),
        ("email", format!("{name}@example.com").into()),
        ("name", name.into()),
        ("created_at", now.into()),
        ("updated_at", now.into()),
    ];
    insert(database, "auth_user", row).await;
}

/// `a` có role `Clerk` (đọc ghi chú trong nhánh) và `Auditor` (đọc ghi chú cả khách), quản trị `chief`; `people` giữ
/// `Clerk` ở North nên có tài khoản ở cả hai khách sau khi tách.
async fn pair(test: &TestDatabase, people: &[&str]) -> (Pair, Vec<Uuid>, Uuid) {
    pair_in(app(test).await, people).await
}

pub(super) async fn pair_in(app: TestApp, people: &[&str]) -> (Pair, Vec<Uuid>, Uuid) {
    let north = branch(&app).await;
    let a = tenant(&app, "a").await;
    let (main, root) = (a.database().clone(), a.id().as_uuid());
    account(&app, "a", "chief").await;
    // `admin` dựng sẵn chỉ có hiệu lực khi đã bật MFA; bài này xét quyền, không xét MFA.
    let open = Query::update()
        .table(Alias::new("auth_role"))
        .value(Alias::new("requires_mfa"), false)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(root))
        .to_owned();
    main.write().execute(&open).await.unwrap();
    let clerk = role(&main, root, "Clerk", &[("notes.read", "subtree")]).await;
    let auditor = role(&main, root, "Auditor", &[("notes.read", "tenant")]).await;
    let mut ids = Vec::new();
    for name in people {
        let id = account(&app, "a", name).await;
        member(&main, root, id, clerk, north.as_uuid()).await;
        ids.push(id);
    }
    note(&app, root, "Head office plan").await;
    note(&app, north.as_uuid(), "North plan").await;
    let moved = quiet_split(&app, "a", north, "a-north", "spare").await;
    let (spare, n) = (moved.database().clone(), moved.id().as_uuid());
    (Pair { app, main, root, spare, n }, ids, auditor)
}

impl Pair {
    async fn plan(&self) -> autoxide_kernel::unstable::tenancy::RelocationPlan {
        let merge = RelocationInput::new(RelocationKind::Merge, "a-north", "Comes back.")
            .into(Some("a".to_owned()))
            .under_org(Some(self.root));
        let service = self.app.api::<TenantRelocations>().unwrap();
        service.plan(&merge, Language::En).await.unwrap()
    }

    /// Kế hoạch gộp: các cảnh báo `(code, câu)`.
    pub(super) async fn warnings(&self) -> Vec<(String, String)> {
        let plan = self.plan().await;
        assert!(plan.ready, "{plan:?}");
        plan.warnings.into_iter().map(|warning| (warning.code, warning.message)).collect()
    }

    pub(super) async fn merge(&self) {
        quiet_merge(&self.app, "a-north", "a", OrgId::from_uuid(self.root)).await;
    }

    /// Người `name` đăng nhập vào `a` bằng mật khẩu.
    pub(super) async fn token(&self, name: &str) -> String {
        let email = format!("{name}@example.com");
        crate::e2e::usable::kit::login_in(&self.app, "a", &email, PASSWORD).await
    }

    pub(super) async fn status(&self, token: &str, path: &str) -> u16 {
        self.app.get(path).token(token).send().await.unwrap().status_code().as_u16()
    }

    /// Nút của các ghi chú người cầm `token` thấy ở `a` (tiêu đề bị che với người không có quyền đọc dữ liệu cá nhân).
    pub(super) async fn notes(&self, token: &str) -> Vec<String> {
        let answer = self.app.get("/api/v1/notes").token(token).send().await.unwrap();
        if answer.status_code() != 200 {
            return vec![answer.json()["code"].as_str().unwrap().to_owned()];
        }
        let body = answer.json();
        let name = |note: &Value| match note["org_id"].as_str() {
            Some(id) if id == self.root.to_string() => "root".to_owned(),
            Some(id) if id == self.n.to_string() => "north".to_owned(),
            other => format!("{other:?}"),
        };
        let mut units: Vec<String> = body["data"].as_array().unwrap().iter().map(name).collect();
        units.sort();
        units
    }
}

/// Các cảnh báo `(code, câu)` của kế hoạch tách nút `north` khỏi `a`.
pub(super) async fn split_plan(app: &TestApp, north: OrgId) -> Vec<(String, String)> {
    let split = RelocationInput::new(RelocationKind::Split, "a", "Becomes its own company.")
        .org_id(Some(north.as_uuid()))
        .slug(Some("a-north".to_owned()))
        .name(Some("A North".to_owned()))
        .placement(Some("spare".to_owned()));
    let plan = app.api::<TenantRelocations>().unwrap().plan(&split, Language::En).await.unwrap();
    assert!(plan.ready, "{plan:?}");
    plan.warnings.into_iter().map(|warning| (warning.code, warning.message)).collect()
}

pub(super) fn message<'a>(warnings: &'a [(String, String)], code: &str) -> &'a str {
    let found: Vec<&str> =
        warnings.iter().filter(|(found, _)| found == code).map(|(_, text)| text.as_str()).collect();
    assert_eq!(found.len(), 1, "{code}: {warnings:?}");
    found[0]
}

/// Quản trị của khách bị gộp không thành quản trị của khách nhận.
#[tokio::test]
async fn merge_makes_no_one_an_admin_of_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let (pair, people, _) = pair(test, &["lan"]).await;
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("auth_role"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(pair.n))
            .and_where(Expr::col(Alias::new("name")).eq("admin"))
            .to_owned();
        let found = pair.spare.write().query_one(&select).await.unwrap().unwrap();
        let admin: Uuid = found.try_get("", "id").unwrap();
        member(&pair.spare, pair.n, people[0], admin, pair.n).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        let lan = pair.token("lan").await;
        assert_eq!(pair.status(&lan, "/api/v1/auth/users").await, 403);
        assert_eq!(pair.notes(&lan).await, ["north"]);
        let chief = pair.token("chief").await;
        assert_eq!(pair.status(&chief, "/api/v1/auth/users").await, 200);
        let said = message(&warnings, "auth.merge_memberships_left_out");
        assert!(said.contains("`admin` (1)"), "{said}");
        assert!(warnings.iter().all(|(code, _)| code != "auth.merge_sso_only"), "{warnings:?}");
    })
    .await
    .unwrap();
}

/// Role cho quyền cả khách bị gộp: role riêng của nó thu về nhánh, role chung với khách nhận thì membership không sang.
#[tokio::test]
async fn merge_narrows_tenant_wide_roles_to_the_branch() {
    TestDatabase::run(async |test| {
        let (pair, people, auditor) = pair(test, &["minh", "hoa"]).await;
        let grants = [("notes.read", "tenant"), ("auth.users.read", "tenant")];
        let lead = role(&pair.spare, pair.n, "Lead", &grants).await;
        member(&pair.spare, pair.n, people[0], lead, pair.n).await;
        member(&pair.spare, pair.n, people[1], auditor, pair.n).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        for name in ["minh", "hoa"] {
            let token = pair.token(name).await;
            assert_eq!(pair.notes(&token).await, ["north"], "{name}");
            assert_eq!(pair.status(&token, "/api/v1/auth/users").await, 403, "{name}");
        }
        // Role riêng vẫn sang, membership của nó cũng vậy; permission không theo nút bị bỏ khỏi role.
        assert_eq!(count(&pair.main, "auth_user_role", ("role_id", lead)).await, 1);
        assert_eq!(count(&pair.main, "auth_role_permission", ("role_id", lead)).await, 1);
        let said = message(&warnings, "auth.merge_memberships_left_out");
        assert!(said.contains("`Auditor` (1)"), "{said}");
        let said = message(&warnings, "auth.merge_permissions_left_out");
        assert!(said.contains("`Lead` (auth.users.read)"), "{said}");
    })
    .await
    .unwrap();
}

/// Role có ở cả hai khách giữ đúng permission và luật kích hoạt của khách nhận.
#[tokio::test]
async fn merge_adds_nothing_to_a_role_of_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let (pair, _, auditor) = pair(test, &["lan"]).await;
        grant(&pair.spare, pair.n, auditor, "auth.users.read", "tenant").await;
        let (_, mut rule) = row_of(pair.n);
        rule.extend([
            ("role_id", auditor.into()),
            ("max_minutes", 480.into()),
            ("requires_approval", false.into()),
            ("updated_at", Timestamp::now().into()),
        ]);
        insert(&pair.spare, "auth_role_activation_rules", rule).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        assert_eq!(count(&pair.main, "auth_role_permission", ("role_id", auditor)).await, 1);
        assert_eq!(count(&pair.main, "auth_role_activation_rules", ("role_id", auditor)).await, 0);
        let said = message(&warnings, "auth.merge_role_changes_left_out");
        assert!(said.contains("`Auditor`"), "{said}");
    })
    .await
    .unwrap();
}

/// Endpoint cả khách của khách bị gộp thành endpoint của nhánh mới.
#[tokio::test]
async fn merge_ties_tenant_wide_webhooks_to_the_branch() {
    TestDatabase::run(async |test| {
        let (pair, _, _) = pair(test, &["lan"]).await;
        let (id, mut row) = row_of(pair.n);
        let now = Timestamp::now();
        row.extend([
            ("url", "https://north.example.com/hook".into()),
            ("description", "".into()),
            ("secret", "".into()),
            ("events", "*".into()),
            ("header_names", "[]".into()),
            ("created_at", now.into()),
            ("updated_at", now.into()),
        ]);
        insert(&pair.spare, "webhooks_endpoint", row).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        let main = &pair.main;
        assert_eq!(values::<Uuid>(main, "webhooks_endpoint", "id", pair.root).await, [id]);
        let units = values::<Option<Uuid>>(main, "webhooks_endpoint", "org_id", pair.root).await;
        assert_eq!(units, [Some(pair.n)]);
        let said = message(&warnings, "webhooks.merge_endpoints_narrowed");
        assert!(said.starts_with("1 "), "{said}");
    })
    .await
    .unwrap();
}

pub(super) async fn provider(
    database: &Database,
    tenant: Uuid,
    slug: &str,
    default_role: Option<Uuid>,
) -> Uuid {
    let (id, mut row) = row_of(tenant);
    let now = Timestamp::now();
    row.extend([
        ("slug", slug.into()),
        ("kind", "oidc".into()),
        ("name", slug.into()),
        ("issuer", format!("https://{slug}.example.com").into()),
        ("client_id", "app".into()),
        ("client_secret", "".into()),
        ("scopes", "openid".into()),
        ("redirect_uris", "[]".into()),
        ("allow_signup", true.into()),
        ("default_role_id", default_role.into()),
        ("realm", "staff".into()),
        ("enabled", true.into()),
        ("configured_by", Uuid::now_v7().into()),
        ("created_at", now.into()),
        ("updated_at", now.into()),
    ]);
    insert(database, "auth_oidc_provider", row).await;
    id
}

async fn identity(database: &Database, tenant: Uuid, user: Uuid, provider: Uuid) {
    let (id, mut row) = row_of(tenant);
    row.extend([
        ("user_id", user.into()),
        ("provider_id", provider.into()),
        ("subject", id.to_string().into()),
        ("email_verified", true.into()),
        ("created_at", Timestamp::now().into()),
    ]);
    insert(database, "auth_identity", row).await;
}

/// Nhà cung cấp đăng nhập riêng của khách bị gộp sang ở trạng thái tắt, gắn vào nhánh; kế hoạch nêu tên và số người chỉ
/// đăng nhập được bằng nó.
#[tokio::test]
async fn merge_opens_no_new_sign_in_provider() {
    TestDatabase::run(async |test| {
        let (pair, _, auditor) = pair(test, &["lan"]).await;
        let north = tenant(&pair.app, "a-north").await;
        let accounts = pair.app.api::<dyn Accounts>().unwrap();
        let sso = accounts.create(&north, NewAccount::new("sso@example.com", "Sso")).await.unwrap();
        let both = account(&pair.app, "a-north", "both").await;
        let id = provider(&pair.spare, pair.n, "north-login", Some(auditor)).await;
        identity(&pair.spare, pair.n, sso.id, id).await;
        identity(&pair.spare, pair.n, both, id).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        let main = &pair.main;
        assert_eq!(values::<Uuid>(main, "auth_oidc_provider", "id", pair.root).await, [id]);
        assert_eq!(values::<bool>(main, "auth_oidc_provider", "enabled", pair.root).await, [false]);
        let by = values::<Option<Uuid>>(main, "auth_oidc_provider", "configured_by", pair.root);
        assert_eq!(by.await, [None], "người ở khách nhận xác nhận khi bật lại");
        let unit = values::<Option<Uuid>>(main, "auth_oidc_provider", "default_org_id", pair.root);
        assert_eq!(unit.await, [Some(pair.n)]);
        assert_eq!(count(main, "auth_identity", ("tenant_id", pair.root)).await, 2);
        let said = message(&warnings, "auth.merge_providers_off");
        assert!(said.contains("`north-login` (1)"), "{said}");
    })
    .await
    .unwrap();
}

/// Tài khoản có ở cả hai khách giữ cách đăng nhập và nơi nhận thông báo của khách nhận, không nhận thêm gì.
#[tokio::test]
async fn merge_adds_no_way_into_an_account_of_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let (pair, people, auditor) = pair(test, &["lan"]).await;
        let (lan, now) = (people[0], Timestamp::now());
        let id = provider(&pair.spare, pair.n, "north-login", Some(auditor)).await;
        identity(&pair.spare, pair.n, lan, id).await;
        type Rows = Vec<(&'static str, Vec<(&'static str, sea_orm::Value)>)>;
        let rows: Rows = vec![
            (
                "auth_passkey",
                vec![
                    ("id", Uuid::now_v7().into()),
                    ("credential_id", vec![1_u8].into()),
                    ("user_handle", vec![1_u8].into()),
                    ("static_state", vec![1_u8].into()),
                    ("dynamic_state", vec![1_u8].into()),
                    ("name", "Key".into()),
                    ("created_at", now.into()),
                ],
            ),
            (
                "auth_recovery_code",
                vec![
                    ("id", Uuid::now_v7().into()),
                    ("code_hash", "hash".into()),
                    ("created_at", now.into()),
                ],
            ),
            (
                "auth_totp",
                vec![
                    ("id", Uuid::now_v7().into()),
                    ("secret", "".into()),
                    ("confirmed_at", now.into()),
                    ("created_at", now.into()),
                ],
            ),
            (
                "auth_user_phone",
                vec![
                    ("number", "+84900000001".into()),
                    ("verified_at", now.into()),
                    ("updated_at", now.into()),
                ],
            ),
            (
                "notifications_push_subscriptions",
                vec![
                    ("id", Uuid::now_v7().into()),
                    ("endpoint", "https://push.example.com/1".into()),
                    ("endpoint_key", "key".into()),
                    ("p256dh", "p".into()),
                    ("auth_secret", "".into()),
                    ("failures", 0.into()),
                    ("created_at", now.into()),
                ],
            ),
            (
                "notifications_device_tokens",
                vec![
                    ("id", Uuid::now_v7().into()),
                    ("platform", "android".into()),
                    ("token", "".into()),
                    ("token_key", "key".into()),
                    ("app_id", "app".into()),
                    ("failures", 0.into()),
                    ("created_at", now.into()),
                ],
            ),
        ];
        let tables: Vec<&str> = rows.iter().map(|(table, _)| *table).collect();
        for (table, mut row) in rows {
            row.extend([("tenant_id", pair.n.into()), ("user_id", lan.into())]);
            insert(&pair.spare, table, row).await;
        }
        let warnings = pair.warnings().await;
        pair.merge().await;
        let mut arrived = Vec::new();
        for table in tables.into_iter().chain(["auth_identity"]) {
            if count(&pair.main, table, ("user_id", lan)).await > 0 {
                arrived.push(table);
            }
        }
        assert_eq!(arrived, Vec::<&str>::new());
        pair.token("lan").await;
        let said = message(&warnings, "auth.merge_sign_in_kept");
        assert!(said.starts_with("1 "), "{said}");
    })
    .await
    .unwrap();
}

/// Uỷ quyền xuống khách con, chia sẻ bản ghi và kết nối SCIM của khách bị gộp không sang.
#[tokio::test]
async fn merge_brings_no_delegation_share_or_directory_connection() {
    TestDatabase::run(async |test| {
        let (pair, people, auditor) = pair(test, &["lan"]).await;
        let now = Timestamp::now();
        let (_, mut delegation) = row_of(pair.n);
        delegation.extend([
            ("child_tenant_id", Uuid::now_v7().into()),
            ("role_id", auditor.into()),
            ("org_id", Uuid::now_v7().into()),
            ("reason", "Support".into()),
            ("created_at", now.into()),
        ]);
        insert(&pair.spare, "auth_delegation", delegation).await;
        let (_, mut share) = row_of(pair.n);
        share.extend([
            ("object_kind", "notes.note".into()),
            ("object_id", Uuid::now_v7().into()),
            ("subject_kind", "role".into()),
            ("subject_id", auditor.into()),
            ("relation", "viewer".into()),
            ("granted_by", people[0].into()),
            ("created_at", now.into()),
        ]);
        insert(&pair.spare, "kernel_shares", share).await;
        let (_, mut mapping) = row_of(pair.n);
        mapping.extend([
            ("group_id", Uuid::now_v7().into()),
            ("org_id", pair.n.into()),
            ("role_id", auditor.into()),
            ("created_by", people[0].into()),
            ("created_at", now.into()),
        ]);
        insert(&pair.spare, "auth_scim_group_mappings", mapping).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        let mut arrived = Vec::new();
        for table in ["auth_delegation", "kernel_shares", "auth_scim_group_mappings"] {
            if count(&pair.main, table, ("tenant_id", pair.root)).await > 0 {
                arrived.push(table);
            }
        }
        assert_eq!(arrived, Vec::<&str>::new());
        message(&warnings, "relocation_shares_left_out");
        message(&warnings, "auth.merge_connections_left_out");
    })
    .await
    .unwrap();
}

/// Lệnh cấm của khách bị gộp không mất theo thứ bị bỏ lại, cũng không khoá người của khách nhận: kế hoạch chặn, nêu tên
/// role; gỡ như câu lỗi bảo thì gộp được và lệnh cấm vẫn áp.
#[tokio::test]
async fn merge_is_refused_when_a_ban_would_be_lost_or_spread() {
    TestDatabase::run(async |test| {
        let (pair, people, auditor) = pair(test, &["lan"]).await;
        let north = tenant(&pair.app, "a-north").await;
        let accounts = pair.app.api::<dyn Accounts>().unwrap();
        let account = NewAccount::new("minh@example.com", "Minh").password(Some(PASSWORD.into()));
        let minh = accounts.create(&north, account).await.unwrap().id;
        // Lệnh cấm lan sang khách nhận chỉ hại người đang có role ở đó.
        member(&pair.main, pair.root, people[0], auditor, pair.root).await;
        let reader = [("notes.read", "subtree"), ("notes.write", "subtree")];
        let reader = role(&pair.spare, pair.n, "Reader", &reader).await;
        // Khách bị gộp thêm lệnh cấm vào role hai khách cùng có; `minh` còn role khác cho phép đúng việc đó.
        ban(&pair.spare, pair.n, auditor, "notes.write").await;
        member(&pair.spare, pair.n, minh, auditor, pair.n).await;
        let blocking = async || -> Vec<(String, String)> {
            let plan = pair.plan().await;
            assert_eq!(plan.ready, plan.blocking.is_empty(), "{plan:?}");
            plan.blocking.into_iter().map(|reason| (reason.code, reason.message)).collect()
        };
        assert_eq!(blocking().await, [], "no other membership: nothing to forbid");
        member(&pair.spare, pair.n, minh, reader, pair.n).await;
        let refused = blocking().await;
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].0, "auth.merge_ban_lost");
        assert!(refused[0].1.contains("`Auditor`"), "{refused:?}");

        // Lệnh cấm chuyển sang một role riêng.
        let delete = Query::delete()
            .from_table(Alias::new("auth_role_permission"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(pair.n))
            .and_where(Expr::col(Alias::new("effect")).eq("deny"))
            .to_owned();
        pair.spare.write().execute(&delete).await.unwrap();
        let no_writing = role(&pair.spare, pair.n, "No writing", &[]).await;
        ban(&pair.spare, pair.n, no_writing, "notes.write").await;
        member(&pair.spare, pair.n, minh, no_writing, pair.n).await;
        member(&pair.spare, pair.n, people[0], no_writing, pair.n).await;
        let refused = blocking().await;
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].0, "auth.merge_ban_spreads");
        assert!(refused[0].1.contains("`No writing`"), "{refused:?}");

        let delete = Query::delete()
            .from_table(Alias::new("auth_user_role"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(pair.n))
            .and_where(Expr::col(Alias::new("user_id")).eq(people[0]))
            .and_where(Expr::col(Alias::new("role_id")).eq(no_writing))
            .to_owned();
        pair.spare.write().execute(&delete).await.unwrap();
        assert_eq!(blocking().await, []);
        pair.merge().await;
        let token = pair.token("minh").await;
        assert_eq!(pair.notes(&token).await, ["north"]);
        let body = json!({"title": "No", "body": "text", "org_id": pair.n});
        let answer = pair.app.post("/api/v1/notes").token(&token).json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), 403, "{}", answer.text());
    })
    .await
    .unwrap();
}

/// Lời mời đang chờ không sang; danh tính liên kết qua nhà cung cấp hai khách cùng có cũng vậy (khách bị gộp đổi được nơi
/// xác nhận chúng), và email của tài khoản mới không được coi là đã xác minh.
#[tokio::test]
async fn merge_trusts_no_invitation_identity_or_verified_email_of_the_merged_tenant() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = tenant(&app, "a").await;
        let (main, root) = (a.database().clone(), a.id().as_uuid());
        let shared = provider(&main, root, "login", None).await;
        let (pair, _, auditor) = pair_in(app, &["lan"]).await;
        let north = tenant(&pair.app, "a-north").await;
        let accounts = pair.app.api::<dyn Accounts>().unwrap();
        let sso = accounts.create(&north, NewAccount::new("sso@example.com", "Sso")).await.unwrap();
        identity(&pair.spare, pair.n, sso.id, shared).await;
        let verify = Query::update()
            .table(Alias::new("auth_user"))
            .value(Alias::new("email_verified_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(sso.id))
            .to_owned();
        pair.spare.write().execute(&verify).await.unwrap();
        let now = Timestamp::now();
        for status in ["pending", "accepted"] {
            let (_, mut invitation) = row_of(pair.n);
            invitation.extend([
                ("email", format!("{status}@example.com").into()),
                ("name", "Guest".into()),
                ("org_id", pair.n.into()),
                ("role_ids", json!([auditor]).to_string().into()),
                ("status", status.into()),
                ("expires_at", now.into()),
                ("created_at", now.into()),
                ("updated_at", now.into()),
            ]);
            insert(&pair.spare, "auth_invitation", invitation).await;
        }
        let warnings = pair.warnings().await;
        pair.merge().await;
        let invited = values::<String>(&pair.main, "auth_invitation", "status", pair.root).await;
        assert_eq!(invited, ["accepted"]);
        assert_eq!(count(&pair.main, "auth_identity", ("tenant_id", pair.root)).await, 0);
        assert_eq!(count(&pair.main, "auth_user", ("id", sso.id)).await, 1);
        let verified =
            values::<Option<Timestamp>>(&pair.main, "auth_user", "email_verified_at", pair.root);
        assert!(verified.await.iter().all(Option::is_none));
        assert!(message(&warnings, "auth.merge_invitations_left_out").starts_with("1 "));
        assert!(message(&warnings, "auth.merge_identities_left_out").contains("`login` (1)"));
        assert!(message(&warnings, "auth.merge_emails_unverified").starts_with("1 "));
    })
    .await
    .unwrap();
}

async fn share(pair: &Pair, note: Uuid, subject: (&str, Uuid)) {
    let (_, mut share) = row_of(pair.root);
    share.extend([
        ("object_kind", "notes.note".into()),
        ("object_id", note.into()),
        ("subject_kind", subject.0.into()),
        ("subject_id", subject.1.into()),
        ("relation", "viewer".into()),
        ("granted_by", Uuid::now_v7().into()),
        ("created_at", Timestamp::now().into()),
    ]);
    insert(&pair.main, "kernel_shares", share).await;
}

/// Bản ghi khách nhận chia sẻ cho một role hai khách cùng có, hay cho một nút đã rời đi khi tách, không tới người của
/// khách bị gộp.
#[tokio::test]
async fn merge_opens_no_record_shared_at_the_receiving_tenant() {
    TestDatabase::run(async |test| {
        let (pair, people, _) = pair(test, &["lan", "minh"]).await;
        let head = values::<Uuid>(&pair.main, "notes_note", "id", pair.root).await;
        assert_eq!(head.len(), 1);
        let clerk = values::<Uuid>(&pair.spare, "auth_user_role", "role_id", pair.n).await[0];
        // `lan` giữ `Clerk` (chung, chỉ đọc trong nhánh); `minh` giữ thêm một role riêng của khách bị gộp ở nút North.
        let reader = role(&pair.spare, pair.n, "Reader", &[("notes.read", "subtree")]).await;
        member(&pair.spare, pair.n, people[1], reader, pair.n).await;
        share(&pair, head[0], ("role", clerk)).await;
        share(&pair, head[0], ("org", pair.n)).await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        let lan = pair.token("lan").await;
        assert_eq!(pair.notes(&lan).await, ["permission_denied"]);
        let minh = pair.token("minh").await;
        assert_eq!(pair.notes(&minh).await, ["north"]);
        for token in [&lan, &minh] {
            let path = format!("/api/v1/notes/{}", head[0]);
            assert_ne!(pair.status(token, &path).await, 200);
        }
        assert!(message(&warnings, "auth.merge_memberships_left_out").contains("`Clerk` (2)"));
        assert!(message(&warnings, "relocation_unit_shares_ended").starts_with("1 "));
        // Chia sẻ cho role vẫn còn với người của khách nhận.
        let ended =
            values::<Option<Timestamp>>(&pair.main, "kernel_shares", "ended_at", pair.root).await;
        assert_eq!(ended.iter().filter(|at| at.is_none()).count(), 1);
    })
    .await
    .unwrap();
}

/// Tài khoản khách bị gộp đã khoá không lấy lại quyền trong nhánh nhờ tài khoản cùng ID còn mở ở khách nhận; lệnh cấm
/// của một role chung không khoá người của khách nhận.
#[tokio::test]
async fn merge_keeps_people_locked_out_of_the_branch_locked_out() {
    TestDatabase::run(async |test| {
        let (pair, people, _) = pair(test, &["lan", "minh"]).await;
        let lock = Query::update()
            .table(Alias::new("auth_user"))
            .value(Alias::new("disabled_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("id")).eq(people[0]))
            .to_owned();
        pair.spare.write().execute(&lock).await.unwrap();
        let other = role(&pair.main, pair.root, "Other", &[("notes.read", "unit")]).await;
        member(&pair.main, pair.root, people[1], other, pair.root).await;
        // Role chung `Interns`: cấm ở cả hai khách, khách bị gộp trao cho tài khoản khách nhận cũng có.
        let interns = role(&pair.main, pair.root, "Interns", &[("notes.read", "subtree")]).await;
        ban(&pair.main, pair.root, interns, "notes.write").await;
        let copy = vec![
            ("tenant_id", pair.n.into()),
            ("id", interns.into()),
            ("name", "Interns".into()),
            ("description", "".into()),
            ("all_permissions", false.into()),
            ("requires_mfa", false.into()),
            ("created_at", Timestamp::now().into()),
            ("updated_at", Timestamp::now().into()),
        ];
        insert(&pair.spare, "auth_role", copy).await;
        member(&pair.spare, pair.n, people[1], interns, pair.n).await;
        let plan = pair.plan().await;
        let codes: Vec<&str> = plan.blocking.iter().map(|reason| reason.code.as_str()).collect();
        assert_eq!(codes, ["auth.merge_ban_spreads"], "{plan:?}");
        let delete = Query::delete()
            .from_table(Alias::new("auth_user_role"))
            .and_where(Expr::col(Alias::new("role_id")).eq(interns))
            .to_owned();
        pair.spare.write().execute(&delete).await.unwrap();

        let warnings = pair.warnings().await;
        pair.merge().await;
        assert_eq!(count(&pair.main, "auth_user_role", ("user_id", people[0])).await, 0);
        assert_eq!(count(&pair.main, "auth_user_role", ("user_id", people[1])).await, 2);
        let lan = pair.token("lan").await;
        assert_eq!(pair.notes(&lan).await, ["permission_denied"]);
        assert!(message(&warnings, "auth.merge_accounts_locked").contains("1 are turned off"));
    })
    .await
    .unwrap();
}

/// Khách nhận vừa nới một role chung, bản sao đọc chưa thấy: lượt gộp xét theo bản vừa commit.
#[tokio::test]
async fn merge_judges_the_roles_of_the_receiving_tenant_as_committed() {
    TestDatabase::run(async |test| {
        let (pair, people, _) = pair(test, &["lan"]).await;
        let held = values::<Uuid>(&pair.spare, "auth_user_role", "role_id", pair.n).await;
        let clerk = held[0];
        assert_eq!(count(&pair.spare, "auth_user_role", ("user_id", people[0])).await, 1);
        test.freeze_reads(&pair.main).await.unwrap();
        grant(&pair.main, pair.root, clerk, "auth.users.read", "tenant").await;
        let warnings = pair.warnings().await;
        pair.merge().await;
        assert_eq!(count(&pair.main, "auth_user_role", ("user_id", people[0])).await, 0);
        let said = message(&warnings, "auth.merge_memberships_left_out");
        assert!(said.contains("`Clerk` (1)"), "{said}");
    })
    .await
    .unwrap();
}

/// Role cho đọc bản ghi của chính mình (`own`) không theo nút: không mở lại bản ghi cũ của tài khoản hai khách cùng có ở
/// nhánh khác, trừ khi khách nhận vẫn cho họ permission đó. Khách nhận chỉ cho đăng nhập qua nhà cung cấp: kế hoạch nêu
/// số người mất đường đăng nhập.
#[tokio::test]
async fn merge_reopens_no_own_records_and_names_people_without_a_way_in() {
    TestDatabase::run(async |test| {
        let (pair, people, auditor) = pair(test, &["lan", "minh"]).await;
        member(&pair.main, pair.root, people[1], auditor, pair.root).await;
        let author = role(&pair.spare, pair.n, "Author", &[("notes.read", "own")]).await;
        for person in &people {
            member(&pair.spare, pair.n, *person, author, pair.n).await;
        }
        account(&pair.app, "a-north", "hoa").await;
        // Ghi thẳng, nên trước lần đọc đầu tiên: cài đặt theo nút có cache ngắn.
        let setting = vec![
            ("tenant_id", pair.root.into()),
            ("org_id", pair.root.into()),
            ("key", "auth.sso_only".into()),
            ("value", "true".into()),
            ("updated_at", Timestamp::now().into()),
        ];
        insert(&pair.main, "organizations_setting", setting).await;
        let warnings = pair.warnings().await;
        assert!(message(&warnings, "auth.merge_sso_only").contains("1 staff account(s)"));
        let said = message(&warnings, "auth.merge_own_memberships_left_out");
        assert!(said.starts_with("1 "), "{said}");
        pair.merge().await;
        assert_eq!(count(&pair.main, "auth_user_role", ("role_id", author)).await, 1);
        assert_eq!(count(&pair.main, "auth_user_role", ("user_id", people[0])).await, 1);
    })
    .await
    .unwrap();
}
