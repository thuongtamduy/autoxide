//! Kế hoạch truy vấn của các danh sách `auth` có index thêm ở `m0005_list_indexes`: trang đầu phải đi thẳng theo
//! index khớp lọc + sắp + id, không đọc cả phạm vi rồi sắp (SQLite: `USE TEMP B-TREE FOR ORDER BY`; Postgres: nút
//! `Sort`); trên SQLite còn phải dùng đúng index dành cho nó. Postgres chọn kế hoạch theo thống kê, nên trên Postgres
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
        let values = Values { tenant: tenant.id().as_uuid(), role };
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
                    && !line
                        .trim_start()
                        .trim_start_matches("->")
                        .trim_start()
                        .starts_with("Sort")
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
struct Values {
    tenant: Uuid,
    role: Uuid,
}

/// Số dòng dựng sẵn mỗi bảng trên Postgres: đủ lớn để Postgres thích index hơn quét cả bảng rồi sắp.
const ROWS: u32 = 5000;

/// Người dùng thứ `n` dựng sẵn (ID cố định để bảng khác trỏ tới).
fn seeded_user(n: &str) -> String {
    format!("('00000000-0000-0000-0000-' || lpad(({n})::text, 12, '0'))::uuid")
}

/// Dựng `ROWS` dòng cho mỗi bảng có danh sách cần kiểm (Postgres), rồi `ANALYZE`. Người dùng 1..50 sở hữu các dòng
/// khác (dòng của người dùng 1 đều thuộc khách thật); khoảng 1/10 key và lời mời ở trạng thái `pending`.
async fn seed(database: &autoxide_kernel::db::AllTenants<'_>, values: &Values) {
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
             CASE WHEN n % 4 = 0 THEN 'staff' ELSE 'end_user' END, 'person', now(), now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_api_key (tenant_id, id, user_id, name, prefix, key_hash, status, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, 'seed', 'axk1_seed', md5(n::text), \
             CASE WHEN n % 10 = 0 THEN 'pending' ELSE 'active' END, now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_user_role (tenant_id, id, user_id, role_id, org_id, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, {role}, gen_random_uuid(), now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_refresh_token (tenant_id, id, family_id, user_id, token_hash, expires_at, created_at) \
             SELECT {tenant}, gen_random_uuid(), gen_random_uuid(), {owner}, md5(n::text), \
             now() + interval '1 day', now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_invitation (tenant_id, id, email, name, org_id, role_ids, status, expires_at, \
             created_at, updated_at) \
             SELECT {tenant}, gen_random_uuid(), 'seed' || n || '@example.com', 'Seed', gen_random_uuid(), '[]', \
             CASE WHEN n % 10 = 0 THEN 'pending' ELSE 'accepted' END, now() + interval '1 day', now(), now() \
             FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_passkey (tenant_id, id, user_id, credential_id, user_handle, static_state, \
             dynamic_state, name, created_at) \
             SELECT {tenant}, gen_random_uuid(), {owner}, decode(md5(n::text), 'hex'), '\\x00'::bytea, \
             '\\x00'::bytea, '\\x00'::bytea, 'seed', now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_role_activations (id, tenant_id, user_id, role_id, org_id, reason, minutes, status, \
             created_at) \
             SELECT gen_random_uuid(), {tenant}, {owner}, {role}, gen_random_uuid(), 'seed', 60, \
             CASE WHEN n % 2 = 0 THEN 'ended' ELSE 'active' END, now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_emergency_accounts (id, tenant_id, user_id, created_at) \
             SELECT gen_random_uuid(), {tenant}, {user}, now() FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_support_requests (id, tenant_id, target_tenant_id, staff_user_id, role_id, scope, \
             hours, reason, status, expires_at, created_at, permissions) \
             SELECT gen_random_uuid(), {tenant}, gen_random_uuid(), {owner}, {role}, 'tenant', 1, 'seed', \
             'pending', now() + interval '1 day', now(), '[]' FROM generate_series(1, {ROWS}) AS n"
        ),
        format!(
            "INSERT INTO auth_tenant_guardrails (id, tenant_id, set_by_tenant_id, max_permissions, updated_by, \
             updated_at) \
             SELECT gen_random_uuid(), gen_random_uuid(), \
             CASE WHEN n % 50 = 0 THEN {real_tenant} ELSE gen_random_uuid() END, '[]', gen_random_uuid(), now() \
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
    ] {
        transaction.sql(&format!("ANALYZE {table}")).execute().await.unwrap();
    }
    transaction.commit().await.unwrap();
}

/// Kế hoạch của câu `sql` (như kernel gửi, tham số là `?` / `$n`). SQLite: `EXPLAIN QUERY PLAN`, tham số để trống.
/// Postgres: `EXPLAIN` sau khi điền tham số (`values`).
async fn plan(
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
    while let Some(at) = rest.find('$') {
        let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
        inlined.push_str(&rest[..at]);
        // Cột gần nhất trước tham số: chữ trong ngoặc kép cuối cùng.
        let column = inlined.rsplit('"').nth(1).unwrap_or_default().to_owned();
        let value = if inlined.trim_end().ends_with("LIMIT") {
            "21".to_owned()
        } else if column.ends_with("tenant_id") {
            format!("'{}'::uuid", values.tenant)
        } else if column == "role_id" {
            format!("'{}'::uuid", values.role)
        } else if column == "id" || column.ends_with("_id") {
            "'00000000-0000-0000-0000-000000000001'::uuid".to_owned()
        } else if column.ends_with("_at") {
            "now()".to_owned()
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
