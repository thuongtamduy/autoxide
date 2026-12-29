//! Nâng từ bản 0.9.1 (theo `crates/app/migration-releases.json`) qua `m0021_drop_scim` trên dữ liệu có SCIM: tài
//! khoản và role SCIM đã cấp còn nguyên, sáu bảng mất, permission của SCIM rời role và API key mà không cho
//! thêm permission nào; lùi về 0.9.1 rồi nâng lại cho cùng kết quả. Cả SQLite và Postgres.

use autoxide_kernel::access::Permission;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Migration của module ở bản 0.9.1.
const RELEASED: &[&str] = &[
    "h0001_jobs_dead_letter_idx",
    "h0002_events_request_origin",
    "h0003_jobs_hidden",
    "h0004_events_via_mcp",
    "m0001_create_auth",
    "m0002_totp_failures",
    "m0003_service_accounts",
    "m0004_pending_registrations",
    "m0005_list_indexes",
    "m0006_delegation_role_index",
    "m0007_role_permission_index",
    "m0008_refresh_signed_out",
    "m0009_membership_unit_user_index",
    "m0010_oauth_revoked_tokens",
    "m0011_admin_requires_mfa",
    "m0012_user_name_search",
    "m0013_scim_token_limits",
    "m0014_user_phone",
    "m0015_identity_verification",
    "m0016_identity_by_owner",
    "m0017_deleted_account_leftovers",
    "m0018_expiry_notices",
];

const TABLES: [&str; 6] = [
    "auth_scim_tokens",
    "auth_scim_users",
    "auth_scim_groups",
    "auth_scim_group_members",
    "auth_scim_group_mappings",
    "auth_scim_grants",
];

struct Seeded {
    user: Uuid,
    role: Uuid,
    key: Uuid,
    membership: Uuid,
}

async fn seed(database: &Database) -> Seeded {
    let (tenant, now) = (Uuid::now_v7(), Timestamp::now());
    let seeded = Seeded {
        user: Uuid::now_v7(),
        role: Uuid::now_v7(),
        key: Uuid::now_v7(),
        membership: Uuid::now_v7(),
    };
    let (group, token) = (Uuid::now_v7(), Uuid::now_v7());
    let tx = all_tenants(database).begin_write().await.unwrap();
    let run = async |sql: &str, values: &[(&str, Uuid)]| {
        let mut query = tx.sql(sql).bind("tid", tenant);
        if sql.contains(":at") {
            query = query.bind("at", now);
        }
        for (name, value) in values {
            query = query.bind(name, *value);
        }
        query.execute().await.unwrap();
    };
    let Seeded { user, role, key, membership } = seeded;
    // Tài khoản SCIM tạo: không mật khẩu, chưa xác minh email.
    run(
        "INSERT INTO auth_user (tenant_id, id, email, name, created_at, updated_at) \
         VALUES (:tid, :id, 'grace@example.com', 'Grace', :at, :at)",
        &[("id", user)],
    )
    .await;
    run(
        "INSERT INTO auth_role (tenant_id, id, name, description, all_permissions, created_at, updated_at) \
         VALUES (:tid, :id, 'editor', '', FALSE, :at, :at)",
        &[("id", role)],
    )
    .await;
    for (permission, effect) in [
        ("auth.users.read", "allow"),
        ("auth.scim.read", "allow"),
        ("auth.scim.manage", "deny"),
        ("auth.roles.manage", "deny"),
    ] {
        run(
            &format!(
                "INSERT INTO auth_role_permission (tenant_id, id, role_id, permission, effect) \
                 VALUES (:tid, :id, :role, '{permission}', '{effect}')"
            ),
            &[("id", Uuid::now_v7()), ("role", role)],
        )
        .await;
    }
    run(
        "INSERT INTO auth_user_role (tenant_id, id, user_id, role_id, org_id, created_at) \
         VALUES (:tid, :id, :user, :role, :tid, :at)",
        &[("id", membership), ("user", user), ("role", role)],
    )
    .await;
    run(
        "INSERT INTO auth_api_key (tenant_id, id, user_id, name, prefix, key_hash, created_at) \
         VALUES (:tid, :id, :user, 'sync', 'axk_1', 'hash', :at)",
        &[("id", key), ("user", user)],
    )
    .await;
    for permission in ["auth.scim.manage", "auth.scim.read", "auth.users.read"] {
        run(
            &format!(
                "INSERT INTO auth_api_key_permission (tenant_id, id, api_key_id, permission) \
                 VALUES (:tid, :id, :key, '{permission}')"
            ),
            &[("id", Uuid::now_v7()), ("key", key)],
        )
        .await;
    }
    run(
        "INSERT INTO auth_scim_tokens (tenant_id, id, name, prefix, token_hash, created_by, created_at) \
         VALUES (:tid, :id, 'Entra', 'axscim1_1', 'hash', :user, :at)",
        &[("id", token), ("user", user)],
    )
    .await;
    run(
        "INSERT INTO auth_scim_users (tenant_id, id, user_name, user_name_key, created_at, updated_at) \
         VALUES (:tid, :user, 'grace@example.com', 'grace@example.com', :at, :at)",
        &[("user", user)],
    )
    .await;
    run(
        "INSERT INTO auth_scim_groups (tenant_id, id, display_name, display_name_key, created_at, updated_at) \
         VALUES (:tid, :id, 'Editors', 'editors', :at, :at)",
        &[("id", group)],
    )
    .await;
    run(
        "INSERT INTO auth_scim_group_members (tenant_id, id, group_id, user_id, created_at) \
         VALUES (:tid, :id, :group, :user, :at)",
        &[("id", Uuid::now_v7()), ("group", group), ("user", user)],
    )
    .await;
    run(
        "INSERT INTO auth_scim_group_mappings (tenant_id, id, group_id, org_id, role_id, created_by, created_at) \
         VALUES (:tid, :id, :group, :tid, :role, :user, :at)",
        &[("id", Uuid::now_v7()), ("group", group), ("role", role), ("user", user)],
    )
    .await;
    run(
        "INSERT INTO auth_scim_grants (tenant_id, id, user_role_id, user_id, org_id, role_id, created_at) \
         VALUES (:tid, :id, :membership, :user, :tid, :role, :at)",
        &[("id", Uuid::now_v7()), ("membership", membership), ("user", user), ("role", role)],
    )
    .await;
    tx.commit().await.unwrap();
    seeded
}

async fn check(database: &Database, seeded: &Seeded) {
    let read = all_tenants(database).read();
    let ids = async |sql: &str| read.sql(sql).all::<(Uuid,)>().await.unwrap();
    // Chỉ còn những gì không thuộc SCIM, và còn nguyên.
    let accounts: Vec<(Uuid, String, bool)> =
        read.sql("SELECT id, email, disabled_at IS NULL FROM auth_user").all().await.unwrap();
    assert_eq!(accounts, [(seeded.user, "grace@example.com".to_owned(), true)]);
    let held: Vec<(Uuid, Uuid, Uuid)> =
        read.sql("SELECT id, user_id, role_id FROM auth_user_role").all().await.unwrap();
    assert_eq!(held, [(seeded.membership, seeded.user, seeded.role)]);
    assert_eq!(ids("SELECT id FROM auth_api_key").await, [(seeded.key,)]);
    let permissions: Vec<(String, String)> = read
        .sql("SELECT permission, effect FROM auth_role_permission ORDER BY permission")
        .all()
        .await
        .unwrap();
    let expected = [("auth.roles.manage", "deny"), ("auth.users.read", "allow")];
    assert_eq!(permissions, expected.map(|(name, effect)| (name.to_owned(), effect.to_owned())));
    let of_key: Vec<(String,)> =
        read.sql("SELECT permission FROM auth_api_key_permission").all().await.unwrap();
    assert_eq!(of_key, [("auth.users.read".to_owned(),)]);
    for table in TABLES {
        let gone = read.sql(&format!("SELECT id FROM {table}")).all::<(Uuid,)>().await;
        assert!(gone.is_err(), "{table}");
    }
}

/// Tính quyền thật của một người, với danh mục permission của module này cộng `more` (permission bản cũ còn có).
fn roles(more: &[&'static str]) -> crate::role::RoleService {
    // Câu mô tả không dùng tới: mượn một câu test đã có bản dịch.
    let of = |module: &str| {
        let own = more.iter().filter(move |name| name.split('.').next() == Some(module));
        own.map(|name| Permission::new(name, "Read notes.")).collect::<Vec<_>>()
    };
    let mut permissions = crate::permissions::all();
    permissions.extend(of("auth"));
    let catalog =
        PermissionCatalog::new(vec![("auth", permissions), ("kernel", of("kernel"))]).unwrap();
    crate::role::RoleService::new(catalog, Outbox::standalone("auth", crate::events::all()))
}

/// Người giữ role toàn quyền cùng một role chỉ cấm `denies`, ở khách mặc định.
async fn denied(database: &Database, email: &str, denies: &[&str]) -> Uuid {
    let (user, now) = (Uuid::now_v7(), Timestamp::now());
    let tenant = TenantContext::default_on(database.clone());
    let tx = tenant.db().begin_write().await.unwrap();
    tx.sql(
        "INSERT INTO auth_user (tenant_id, id, email, name, created_at, updated_at) \
         VALUES (:tenant, :id, :email, 'Eve', :at, :at)",
    )
    .bind("id", user)
    .bind("email", email.to_owned())
    .bind("at", now)
    .execute()
    .await
    .unwrap();
    for everything in [true, false] {
        let role = Uuid::now_v7();
        tx.sql(
            "INSERT INTO auth_role (tenant_id, id, name, description, all_permissions, created_at, updated_at) \
             VALUES (:tenant, :id, :name, '', :everything, :at, :at)",
        )
        .bind("id", role)
        .bind("name", format!("{email} {everything}"))
        .bind("everything", everything)
        .bind("at", now)
        .execute()
        .await
        .unwrap();
        tx.sql(
            "INSERT INTO auth_user_role (tenant_id, id, user_id, role_id, org_id, created_at) \
             VALUES (:tenant, :id, :user, :role, :org, :at)",
        )
        .bind("id", Uuid::now_v7())
        .bind("user", user)
        .bind("role", role)
        .bind("org", tenant.id().as_uuid())
        .bind("at", now)
        .execute()
        .await
        .unwrap();
        for name in denies.iter().filter(|_| !everything) {
            tx.sql(
                "INSERT INTO auth_role_permission (tenant_id, id, role_id, permission, effect) \
                 VALUES (:tenant, :id, :role, :name, 'deny')",
            )
            .bind("id", Uuid::now_v7())
            .bind("role", role)
            .bind("name", (*name).to_owned())
            .execute()
            .await
            .unwrap();
        }
    }
    tx.commit().await.unwrap();
    user
}

/// Người giữ role toàn quyền mà chỉ bị cấm permission của SCIM: trước khi nâng đã có mọi permission còn lại, sau khi nâng
/// không có thêm permission nào nhưng được tính là toàn quyền (ghi chú nâng cấp nêu rõ). Người còn bị cấm thứ khác thì
/// không.
#[tokio::test]
async fn nguoi_toan_quyen_chi_bi_cam_scim_thi_tro_thanh_toan_quyen() {
    let every = || {
        let mut names: Vec<String> =
            crate::permissions::all().iter().map(|one| one.name().to_owned()).collect();
        names.sort();
        names
    };
    let scim = ["auth.scim.read", "auth.scim.manage"];
    TestDatabase::run_upgrade(
        crate::module(),
        RELEASED,
        async |database| {
            let only = denied(database, "eve@example.com", &scim).await;
            let more = [scim[0], scim[1], "auth.roles.manage"];
            let more = denied(database, "mallory@example.com", &more).await;
            let tenant = TenantContext::default_on(database.clone());
            let before = roles(&scim).principal(&tenant, only).await.unwrap();
            assert!(!before.has_all_permissions());
            assert_eq!(before.permissions(), every());
            (only, more)
        },
        async |database, (only, more)| {
            let tenant = TenantContext::default_on(database.clone());
            assert!(roles(&[]).principal(&tenant, *only).await.unwrap().has_all_permissions());
            let still = roles(&[]).principal(&tenant, *more).await.unwrap();
            assert!(!still.has_all_permissions() && !still.allows("auth.roles.manage"));
        },
    )
    .await
    .unwrap();
}

/// Người bị cấm sửa gói thì sau khi nâng vẫn bị cấm sửa hạn mức (thứ thay gói) và không thành người toàn quyền, kể cả khi
/// role còn dòng mang tên mới; lùi lại thì dòng cấm trở về tên cũ. Dòng CHO PHÉP tên cũ không thành quyền mới.
#[tokio::test]
async fn cam_sua_goi_thanh_cam_sua_han_muc() {
    const PLANS: [&str; 2] = ["kernel.plans.read", "kernel.plans.manage"];
    const LIMITS: [&str; 2] = ["kernel.limits.read", "kernel.limits.manage"];
    TestDatabase::run_upgrade(
        crate::module(),
        RELEASED,
        async |database| {
            let kept_out = denied(database, "eve@example.com", &PLANS).await;
            let allowed = denied(database, "bob@example.com", &["auth.roles.manage"]).await;
            let tx = all_tenants(database).begin_write().await.unwrap();
            let named = "(SELECT id FROM auth_role WHERE name = :name)";
            let tenant = TenantContext::default_on(database.clone()).id().as_uuid();
            for (role, permission) in [
                // Còn từ lần nâng trước rồi lùi: dòng cấm phải thắng, không vướng index unique.
                ("eve@example.com false", LIMITS[1]),
                ("bob@example.com false", PLANS[1]),
            ] {
                tx.sql(&format!(
                    "INSERT INTO auth_role_permission (tenant_id, id, role_id, permission, effect) \
                     VALUES (:tid, :id, {named}, :permission, 'allow')"
                ))
                .bind("tid", tenant)
                .bind("id", Uuid::now_v7())
                .bind("name", role.to_owned())
                .bind("permission", permission.to_owned())
                .execute()
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
            (kept_out, allowed)
        },
        async |database, (kept_out, _)| {
            let tenant = TenantContext::default_on(database.clone());
            let principal = roles(&LIMITS).principal(&tenant, *kept_out).await.unwrap();
            assert!(!principal.has_all_permissions());
            for name in LIMITS {
                assert!(!principal.allows(name), "{name}");
            }
            let rows: Vec<(String, String)> = all_tenants(database)
                .read()
                .sql(
                    "SELECT permission, effect FROM auth_role_permission \
                     WHERE permission LIKE 'kernel.%' ORDER BY permission",
                )
                .all()
                .await
                .unwrap();
            let expected = [(LIMITS[1], "deny"), (LIMITS[0], "deny"), (PLANS[1], "allow")];
            assert_eq!(rows, expected.map(|(name, effect)| (name.to_owned(), effect.to_owned())));
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn nang_tu_0_9_1_bo_scim_giu_tai_khoan_va_role() {
    TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
}
