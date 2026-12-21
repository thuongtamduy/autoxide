//! Kế hoạch truy vấn của các danh sách `auth` có index thêm ở `m0005_list_indexes` (và tra uỷ quyền, `m0006`, ở `delegation_tests`): trang đầu phải đi thẳng theo
//! index khớp lọc + sắp + id, không đọc cả phạm vi rồi sắp (SQLite: `USE TEMP B-TREE FOR ORDER BY`; Postgres: nút
//! `Sort`, kể cả `Incremental Sort`); trên SQLite còn phải dùng đúng index dành cho nó. Postgres chọn kế hoạch theo thống kê, nên trên Postgres
//! mỗi bảng được dựng sẵn vài nghìn dòng rồi `ANALYZE` (như `modules/notes/src/list_plan_tests.rs`). Chạy trên SQLite
//! và Postgres.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use uuid::Uuid;

use crate::http::test_support::{PASSWORD, app, bearer, call};
use crate::user::NewUser;

#[tokio::test]
async fn danh_sach_auth_di_theo_index_khong_sap_lai() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let boss =
            services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let user = boss.id;
        let role = services.roles.list(&tenant, &Default::default()).await.unwrap().data[0].id;
        let database = autoxide_testkit::all_tenants(app.database());
        let values = Values { tenant: tenant.id().as_uuid(), role, orgs: Vec::new() };
        if test.backend() == DatabaseBackend::Postgres {
            seed(&database, &values).await;
        }

        // (đường dẫn, bảng của câu danh sách, index phải dùng)
        let cases = [
            ("/users?limit=20".to_owned(), "auth_user", "auth_user_realm_list_idx"),
            ("/end-users?limit=20".to_owned(), "auth_user", "auth_user_realm_list_idx"),
            ("/api-keys?limit=20".to_owned(), "auth_api_key", "auth_api_key_user_idx"),
            ("/all-api-keys?limit=20".to_owned(), "auth_api_key", "auth_api_key_list_idx"),
            (
                "/all-api-keys?limit=20&status=pending".to_owned(),
                "auth_api_key",
                "auth_api_key_status_idx",
            ),
            (
                format!("/all-api-keys?limit=20&user_id={user}"),
                "auth_api_key",
                "auth_api_key_user_idx",
            ),
            ("/memberships?limit=20".to_owned(), "auth_user_role", "auth_user_role_list_idx"),
            (
                format!("/memberships?limit=20&user_id={user}"),
                "auth_user_role",
                "auth_user_role_user_list_idx",
            ),
            (
                format!("/memberships?limit=20&role_id={role}"),
                "auth_user_role",
                "auth_user_role_role_idx",
            ),
            (
                "/me/sessions?limit=20".to_owned(),
                "auth_refresh_token",
                "auth_refresh_token_user_live_idx",
            ),
            (
                "/invitations?limit=20&status=pending".to_owned(),
                "auth_invitation",
                "auth_invitation_status_idx",
            ),
            ("/me/passkeys?limit=20".to_owned(), "auth_passkey", "auth_passkey_user_idx"),
            (
                "/me/role-activations?limit=20".to_owned(),
                "auth_role_activations",
                "auth_role_activations_user_list_idx",
            ),
            (
                format!("/role-activations?limit=20&user_id={user}"),
                "auth_role_activations",
                "auth_role_activations_user_list_idx",
            ),
            (
                "/emergency-accounts?limit=20".to_owned(),
                "auth_emergency_accounts",
                "auth_emergency_accounts_list_idx",
            ),
            (
                "/support-requests?limit=20".to_owned(),
                "auth_support_requests",
                "auth_support_requests_list_idx",
            ),
            (
                "/guardrails?limit=20".to_owned(),
                "auth_tenant_guardrails",
                "auth_tenant_guardrails_setter_sweep_idx",
            ),
        ];
        for (path, table, index) in cases {
            let ((status, _, body), statements) =
                app.statements(call(&app, "GET", &path, Some(&session), None)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let from = format!("FROM \"{table}\"");
            let list = statements
                .iter()
                .find(|sql| sql.contains(&from) && sql.contains("LIMIT"))
                .unwrap_or_else(|| panic!("{path}: {statements:#?}"));
            let plan = plan(&database, test.backend(), &values, list).await;
            let message = format!("{:?} {path}: {list}\n{plan:#?}", test.backend());
            assert!(
                plan.iter().all(|line| !line.contains("TEMP B-TREE")
                    && !line.contains("Sort")
                    && !line.contains("Seq Scan")
                    && line.trim() != format!("SCAN {table}")),
                "{message}"
            );
            // SQLite chọn index theo luật cố định (không thống kê): phải đúng index dành cho danh sách. Postgres chọn
            // theo ước lượng: với dữ liệu dựng sẵn, quét ngược khoá chính rồi lọc cũng không phải sắp — ở đó chỉ đòi
            // không `Sort`, không quét tuần tự (kiểm ở trên).
            if test.backend() == DatabaseBackend::Sqlite {
                assert!(plan.iter().any(|line| line.contains(index)), "{message}");
            } else {
                assert!(plan.iter().any(|line| line.contains("Index")), "{message}");
            }
        }
    })
    .await
    .unwrap();
}

/// Giá trị điền vào tham số của câu khi lập kế hoạch trên Postgres.
pub(crate) struct Values {
    pub(crate) tenant: Uuid,
    pub(crate) role: Uuid,
    /// Nút điền lần lượt vào các tham số của cột `org_id` (hết thì dùng người dùng dựng sẵn thứ nhất như cột khác).
    pub(crate) orgs: Vec<Uuid>,
}

/// Số dòng dựng sẵn mỗi bảng trên Postgres: đủ lớn để Postgres thích index hơn quét cả bảng rồi sắp.
const ROWS: u32 = 5000;

/// Người dùng thứ `n` dựng sẵn (ID cố định để bảng khác trỏ tới).
fn seeded_user(n: &str) -> String {
    format!("('00000000-0000-0000-0000-' || lpad(({n})::text, 12, '0'))::uuid")
}

/// Dựng `ROWS` dòng cho mỗi bảng có danh sách cần kiểm (Postgres), rồi `ANALYZE`. Người dùng 1..50 sở hữu các dòng
/// khác (dòng của người dùng 1 đều thuộc khách thật); khoảng 1/10 key và lời mời ở trạng thái `pending`.
pub(crate) async fn seed(database: &autoxide_kernel::db::AllTenants<'_>, values: &Values) {
    // Nửa số dòng thuộc khách khác: lọc theo khách có chọn lọc như trên máy chủ nhiều khách, mà phạm vi của khách vẫn
    // đủ lớn để sắp lại tốn hơn đi theo index.
    let tenant =
        format!("CASE WHEN n % 2 = 0 THEN '{}'::uuid ELSE gen_random_uuid() END", values.tenant);
    let real_tenant = format!("'{}'::uuid", values.tenant);
    let role = format!("'{}'::uuid", values.role);
    let owner = seeded_user("n % 50 + 1");
    let user = seeded_user("n");
    let statements = [
        format!(
            "INSERT INTO auth_user (tenant_id, id, email, name, realm, kind, created_at, updated_at) \
             SELECT {tenant}, {user}, 'seed' || n || '@example.com', 'Seed', \
             CASE WHEN n % 4 = 0 THEN 'staff' ELSE 'end_user' END, 'person', Timestamp::now(), Timestamp::now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_api_key (tenant_id, id, user_id, name, prefix, key_hash, status, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, 'seed', 'axk1_seed', md5(n::text), \
             CASE WHEN n % 10 = 0 THEN 'pending' ELSE 'active' END, Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_user_role (tenant_id, id, user_id, role_id, org_id, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, {role}, gen_random_uuid(), Timestamp::now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_refresh_token (tenant_id, id, family_id, user_id, token_hash, expires_at, created_at) \
             SELECT {tenant}, gen_random_uuid(), gen_random_uuid(), {owner}, md5(n::text), \
             Timestamp::now() + interval '1 day', Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_invitation (tenant_id, id, email, name, org_id, role_ids, status, expires_at, \
             created_at, updated_at) \
             SELECT {tenant}, gen_random_uuid(), 'seed' || n || '@example.com', 'Seed', gen_random_uuid(), '[]', \
             CASE WHEN n % 10 = 0 THEN 'pending' ELSE 'accepted' END, Timestamp::now() + interval '1 day', Timestamp::now(), Timestamp::now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_passkey (tenant_id, id, user_id, credential_id, user_handle, static_state, \
             dynamic_state, name, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, decode(md5(n::text), 'hex'), '\\x00'::bytea, \
             '\\x00'::bytea, '\\x00'::bytea, 'seed', Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_role_activations (id, tenant_id, user_id, role_id, org_id, reason, minutes, status, \
             created_at) \
             SELECT gen_random_uuid(), {tenant}, {owner}, {role}, gen_random_uuid(), 'seed', 60, \
             CASE WHEN n % 2 = 0 THEN 'ended' ELSE 'active' END, Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_emergency_accounts (id, tenant_id, user_id, created_at) \
             SELECT gen_random_uuid(), {tenant}, {user}, Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_support_requests (id, tenant_id, target_tenant_id, staff_user_id, role_id, scope, \
             hours, reason, status, expires_at, created_at, permissions) \
             SELECT gen_random_uuid(), {tenant}, gen_random_uuid(), {owner}, {role}, 'tenant', 1, 'seed', \
             'pending', Timestamp::now() + interval '1 day', Timestamp::now(), '[]' FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_delegation (tenant_id, id, child_tenant_id, role_id, org_id, reason, expires_at, \
             revoked_at, created_at) \
             SELECT {tenant}, gen_random_uuid(), gen_random_uuid(), \
             CASE WHEN n % 50 = 0 THEN {role} ELSE gen_random_uuid() END, gen_random_uuid(), 'seed', NULL, \
             CASE WHEN n % 3 = 0 THEN Timestamp::now() ELSE NULL END, Timestamp::now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_tenant_guardrails (id, tenant_id, set_by_tenant_id, max_permissions, updated_by, \
             updated_at) \
             SELECT gen_random_uuid(), gen_random_uuid(), \
             CASE WHEN n % 50 = 0 THEN {real_tenant} ELSE gen_random_uuid() END, '[]', gen_random_uuid(), Timestamp::now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
    ];
    let transaction = database.begin_write().await.unwrap();
    for statement in &statements {
        transaction
            .sql(statement)
            .execute()
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error:?}"));
    }
    for table in [
        "auth_user",
        "auth_api_key",
        "auth_user_role",
        "auth_refresh_token",
        "auth_invitation",
        "auth_passkey",
        "auth_role_activations",
        "auth_emergency_accounts",
        "auth_support_requests",
        "auth_tenant_guardrails",
        "auth_delegation",
    ] {
        transaction.sql(&format!("ANALYZE {table}")).execute().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số (`values`).
pub(crate) async fn plan(
    database: &autoxide_kernel::db::AllTenants<'_>,
    backend: DatabaseBackend,
    values: &Values,
    sql: &str,
) -> Vec<String> {
    if backend == DatabaseBackend::Sqlite {
        return database
            .read()
            .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
            .all::<(i64, i64, i64, String)>()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, _, _, detail)| detail)
            .collect();
    }
    database
        .read()
        .sql(&format!("EXPLAIN {}", inline(sql, values)))
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(line,)| line)
        .collect()
}

/// Thay mỗi `$n` bằng một giá trị cùng kiểu với cột đứng trước nó (chỉ để lập kế hoạch): khách thật, role thật, người
/// dùng dựng sẵn thứ nhất.
fn inline(sql: &str, values: &Values) -> String {
    let mut inlined = String::new();
    let mut rest = sql;
    let mut orgs = values.orgs.iter();
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        // Cột gần nhất trước tham số: chữ trong ngoặc kép cuối cùng.
        let column = inlined.rsplit('"').nth(1).unwrap_or_default().to_owned();
        let value = if inlined.trim_end().ends_with("LIMIT") {
            "21".to_owned()
        } else if column.ends_with("tenant_id") {
            format!("'{}'::uuid", values.tenant)
        } else if let Some(org) =
            (column == "org_id" || column == "ancestor_id").then(|| orgs.next()).flatten()
        {
            format!("'{org}'::uuid")
        } else if column == "role_id" {
            format!("'{}'::uuid", values.role)
        } else if column == "id" || column.ends_with("_id") {
            "'00000000-0000-0000-0000-000000000001'::uuid".to_owned()
        } else if column.ends_with("_at") {
            "Timestamp::now()".to_owned()
        } else if column == "status" {
            "'pending'".to_owned()
        } else if column == "realm" {
            "'staff'".to_owned()
        } else if column == "kind" {
            "'person'".to_owned()
        } else {
            "'x'".to_owned()
        };
        inlined.push_str(&value);
        rest = &rest[at + 1 + digits..];
    }
    inlined.push_str(rest);
    inlined
}

/// Membership theo nút kể cả nút trên (`GET /memberships?org_id=…&inherited=true`): `org_id IN (nút, các nút trên)`,
/// trang theo `id`. Không index nào vừa lọc nhiều giá trị vừa giữ thứ tự `id`; cả hai database đi ngược
/// `auth_user_role_list_idx` (khách, id) và lọc nút — không sắp, dừng sau `limit` dòng khớp. Membership của một nhánh
/// thưa thì Postgres chọn `auth_user_role_org_idx` rồi sắp tập khớp (nhỏ, theo ước lượng). Dữ liệu dựng: ~15% membership
/// của khách nằm ở ba nút của nhánh.
#[tokio::test]
async fn membership_theo_nhanh_khong_sap_lai() {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let session = bearer(&app, "boss@example.com", PASSWORD).await;
        let role = services.roles.list(&tenant, &Default::default()).await.unwrap().data[0].id;
        let database = autoxide_testkit::all_tenants(app.database());
        let write = database.begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        let (a, a1) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        OrgTree::insert(&write, tenant.id(), a, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), a1, a, 8).await.unwrap();
        write.commit().await.unwrap();
        let values = Values { tenant: tenant.id().as_uuid(), role, orgs: vec![a1.as_uuid(), a.as_uuid(), root.as_uuid()] };
        if test.backend() == DatabaseBackend::Postgres {
            seed(&database, &values).await;
            let write = database.begin_write().await.unwrap();
            let tenant_expr = format!("CASE WHEN n % 2 = 0 THEN '{}'::uuid ELSE gen_random_uuid() END", values.tenant);
            let owner = seeded_user("(n / 20) % 5000 + 1");
            let org = format!(
                "CASE WHEN n % 20 = 0 THEN '{}'::uuid WHEN n % 20 = 1 THEN '{}'::uuid WHEN n % 20 = 2 THEN '{}'::uuid \
                 ELSE gen_random_uuid() END",
                root.as_uuid(),
                a.as_uuid(),
                a1.as_uuid()
            );
            write
                .sql(&format!(
                    "INSERT INTO auth_user_role (tenant_id, id, user_id, role_id, org_id, created_at) \
                     SELECT {tenant_expr}, gen_random_uuid(), {owner}, '{role}'::uuid, {org}, Timestamp::now() \
                     FROM generate_series(1, 50000) AS n"
                ))
                .execute()
                .await
                .unwrap();
            write.sql("ANALYZE auth_user_role").execute().await.unwrap();
            write.commit().await.unwrap();
        }
        let path = format!("/memberships?limit=20&org_id={}&inherited=true", a1.as_uuid());
        let ((status, _, body), statements) =
            app.statements(call(&app, "GET", &path, Some(&session), None)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = statements
            .iter()
            .find(|sql| sql.contains("FROM \"auth_user_role\"") && sql.contains("LIMIT"))
            .unwrap();
        let plan = plan(&database, test.backend(), &values, list).await;
        let message = format!("{:?}: {list}\n{plan:#?}", test.backend());
        assert!(
            plan.iter().all(|line| !line.contains("TEMP B-TREE")
                && !line.contains("Sort")
                && !line.contains("Seq Scan")
                && line.trim() != "SCAN auth_user_role"),
            "{message}"
        );
        assert!(plan.iter().any(|line| line.contains("auth_user_role_list_idx")), "{message}");
    })
    .await
    .unwrap();
}

/// Lời mời mà người quản lý một nhánh thấy (`GET /invitations` với quyền `auth.invitations.manage` theo cây con): lọc
/// `org_id IN (nút của nhánh, câu con trên cây của kernel)`, trang theo `id`. SQLite đi ngược khoá chính (khách, id),
/// lọc nút — không sắp. Postgres với nhánh thưa (dữ liệu dựng: lời mời ở nút khác) đi cây rồi
/// `auth_invitation_org_idx` và sắp tập khớp nhỏ; không bao giờ quét cả bảng. Nhánh dày cần tách nhánh trong kernel
/// (`col IN (…)` mỗi giá trị một nhánh) — chưa làm.
#[tokio::test]
async fn loi_moi_theo_nhanh_di_theo_index() {
    use autoxide_kernel::access::Scope;
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let boss = NewUser {
            email: "boss@example.com".to_owned(),
            name: "Boss".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let boss =
            services.users.create_with_roles(&tenant, Actor::system(), boss, true).await.unwrap();
        let boss = services.roles.principal(&tenant, boss.id).await.unwrap();
        let database = autoxide_testkit::all_tenants(app.database());
        let write = database.begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        let branch = OrgId::from_uuid(Uuid::now_v7());
        OrgTree::insert(&write, tenant.id(), branch, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let lead_role = crate::role::RoleInput {
            denies: Vec::new(),
            requires_mfa: false,
            name: "branch-lead".to_owned(),
            description: String::new(),
            permissions: Vec::new(),
            grants: vec![("auth.invitations.manage".to_owned(), Scope::Subtree)],
        };
        let lead_role = services.roles.create(&tenant, Actor::system(), lead_role).await.unwrap();
        let lead = NewUser {
            email: "lead@example.com".to_owned(),
            name: "Lead".to_owned(),
            password: Some(PASSWORD.to_owned()),
        };
        let lead = services.users.create(&tenant, Actor::system(), lead).await.unwrap();
        services
            .roles
            .set_memberships(&tenant, &boss, lead.id, vec![(branch.as_uuid(), vec![lead_role.id])])
            .await
            .unwrap();
        let session = bearer(&app, "lead@example.com", PASSWORD).await;
        let values = Values {
            tenant: tenant.id().as_uuid(),
            role: lead_role.id,
            orgs: vec![branch.as_uuid()],
        };
        if test.backend() == DatabaseBackend::Postgres {
            seed(&database, &values).await;
        }
        let ((status, _, body), statements) =
            app.statements(call(&app, "GET", "/invitations?limit=20", Some(&session), None)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let list = statements
            .iter()
            .find(|sql| sql.contains("FROM \"auth_invitation\"") && sql.contains("LIMIT"))
            .unwrap();
        let plan = plan(&database, test.backend(), &values, list).await;
        let message = format!("{:?}: {list}\n{plan:#?}", test.backend());
        assert!(
            plan.iter()
                .all(|line| !line.contains("Seq Scan") && line.trim() != "SCAN auth_invitation"),
            "{message}"
        );
        if test.backend() == DatabaseBackend::Sqlite {
            assert!(plan.iter().all(|line| !line.contains("TEMP B-TREE")), "{message}");
        } else {
            assert!(plan.iter().any(|line| line.contains("auth_invitation_org_idx")), "{message}");
        }
    })
    .await
    .unwrap();
}
