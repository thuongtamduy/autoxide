//! Nâng từ bản 0.0.8 (tới `m0009`, theo `crates/app/migration-releases.json`) qua `m0012_user_name_search` trên dữ liệu
//! thật: mọi người dùng có sẵn của mọi khách — hơn hai lô của bước dữ liệu — có `name_folded = fold(name)`, cột khác
//! giữ nguyên; lùi về 0.0.8 rồi nâng lại cho cùng kết quả. Và nâng từ 0.9 khi còn rào quyền giữa hai khách. Cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::search::fold;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

/// Migration của module ở bản 0.0.8.
const RELEASED: &[&str] = &[
    "h0001_jobs_dead_letter_idx",
    "m0001_create_auth",
    "m0002_totp_failures",
    "m0003_service_accounts",
    "m0004_pending_registrations",
    "m0005_list_indexes",
    "m0006_delegation_role_index",
    "m0007_role_permission_index",
    "m0008_refresh_signed_out",
    "m0009_membership_unit_user_index",
];

/// Hơn hai lô 500 dòng của bước dữ liệu.
const USERS: usize = 1203;

/// Tên có dấu, hoa thường lẫn lộn, ký tự ngoài tiếng Việt, rỗng.
const NAMES: &[&str] =
    &["Nguyễn Văn Ánh", "ĐẶNG THỊ HỒNG", "Zoë Straße", "", "plain ascii", "Ωμέγα"];

/// (id, tên, `updated_at`) của người dùng đã ghi theo dạng bảng của 0.0.8.
type Seeded = Vec<(Uuid, String, Timestamp)>;

async fn seed(database: &Database) -> Seeded {
    let tenants = [Uuid::now_v7(), Uuid::now_v7()];
    let updated = Timestamp::from_unix_seconds(1_700_000_000).unwrap();
    let tx = all_tenants(database).begin_write().await.unwrap();
    let mut seeded = Vec::with_capacity(USERS);
    for index in 0..USERS {
        let id = Uuid::now_v7();
        let name = format!("{} {index}", NAMES[index % NAMES.len()]);
        tx.sql(
            "INSERT INTO auth_user (tenant_id, id, email, name, created_at, updated_at) \
             VALUES (:tid, :id, :email, :name, :at, :at)",
        )
        .bind("tid", tenants[index % 2])
        .bind("id", id)
        .bind("email", format!("user{index}@example.com"))
        .bind("name", name.clone())
        .bind("at", updated)
        .execute()
        .await
        .unwrap();
        seeded.push((id, name, updated));
    }
    tx.commit().await.unwrap();
    seeded
}

async fn check(database: &Database, seeded: &Seeded) {
    let mut rows = all_tenants(database)
        .read()
        .sql("SELECT id, name, name_folded, updated_at FROM auth_user")
        .all::<(Uuid, String, String, Timestamp)>()
        .await
        .unwrap();
    rows.sort_by_key(|row| row.0);
    let mut expected: Vec<(Uuid, String, String, Timestamp)> = seeded
        .iter()
        .map(|(id, name, updated)| (*id, name.clone(), fold(name), *updated))
        .collect();
    expected.sort_by_key(|row| row.0);
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn nang_tu_ban_0_0_8_dien_name_folded_cho_moi_nguoi_dung() {
    TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
}

/// Dòng còn lại của tài khoản đã xoá từ trước được dọn, dòng của tài khoản còn sống giữ nguyên; liên kết đăng nhập có sẵn
/// không được coi là chủ tài khoản tự gắn.
#[tokio::test]
async fn nang_cap_don_dong_cua_tai_khoan_da_xoa() {
    let seed = async |database: &Database| {
        let (tenant, now) = (Uuid::now_v7(), Timestamp::now());
        let (kept, gone) = (Uuid::now_v7(), Uuid::now_v7());
        let tx = all_tenants(database).begin_write().await.unwrap();
        let mut statements = vec![(
            "INSERT INTO auth_user (tenant_id, id, email, name, created_at, updated_at) \
             VALUES (:tid, :uid, :id, 'Ann', :at, :at)",
            kept,
        )];
        for user in [kept, gone] {
            statements.extend([
                (
                    "INSERT INTO auth_emergency_accounts (id, tenant_id, user_id, created_at) \
                     VALUES (:id, :tid, :uid, :at)",
                    user,
                ),
                (
                    "INSERT INTO auth_role_activations (id, tenant_id, user_id, role_id, org_id, reason, minutes, \
                     status, created_at) VALUES (:id, :tid, :uid, :tid, :tid, 'why', 5, 'ended', :at)",
                    user,
                ),
                (
                    "INSERT INTO auth_oauth_grants (tenant_id, id, user_id, client_id, client_name, registration, \
                     redirect_uri, resource, code_challenge, scope, created_at, expires_at) \
                     VALUES (:tid, :id, :uid, 'c', 'C', 'dynamic', 'r', 'r', 'x', '', :at, :at)",
                    user,
                ),
            ]);
        }
        statements.push((
            "INSERT INTO auth_identity (tenant_id, id, user_id, provider_id, subject, email_verified, created_at) \
             VALUES (:tid, :id, :uid, :tid, 's-1', TRUE, :at)",
            kept,
        ));
        for (sql, user) in statements {
            let mut query = tx.sql(sql).bind("tid", tenant).bind("uid", user).bind("at", now);
            let id = Uuid::now_v7();
            query = if sql.contains("auth_user ") {
                query.bind("id", format!("{id}@example.com"))
            } else {
                query.bind("id", id)
            };
            query.execute().await.unwrap();
        }
        tx.commit().await.unwrap();
        kept
    };
    let check = async |database: &Database, kept: &Uuid| {
        for table in ["auth_emergency_accounts", "auth_role_activations", "auth_oauth_grants"] {
            let sql = format!("SELECT user_id FROM {table}");
            let owners: Vec<(Uuid,)> = all_tenants(database).read().sql(&sql).all().await.unwrap();
            assert_eq!(owners, [(*kept,)], "{table}");
        }
        let sql = "SELECT by_owner FROM auth_identity";
        let links: Vec<(bool,)> = all_tenants(database).read().sql(sql).all().await.unwrap();
        assert_eq!(links, [(false,)]);
    };
    TestDatabase::run_upgrade(crate::module(), RELEASED, seed, check).await.unwrap();
}

/// Nâng từ bản 0.9 khi còn rào quyền giữa hai khách: dừng trước khi đổi gì, nói gỡ ở đâu. Gỡ rồi thì hai bảng mất (kể cả lần uỷ quyền đang
/// có), lùi lại thì chúng trở lại trống.
#[tokio::test]
async fn con_rao_quyen_thi_dung_nang_cap() {
    TestDatabase::run(async |test| {
        let database = crate::testing::database(test).await;
        let migrator = || {
            let module = autoxide_kernel::migration::ModuleMigrations::new("auth", super::all());
            autoxide_kernel::unstable::migration::Migrator::new(vec![module]).unwrap()
        };
        let back = super::all().iter().rev().position(|m| m.name() == "m0019_flat_tenants");
        let back = u32::try_from(back.unwrap() + 1).unwrap();
        migrator().down(&database, "auth", back).await.unwrap();
        let (setter, limited) = (Uuid::now_v7(), Uuid::now_v7());
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql(
            "INSERT INTO auth_tenant_guardrails (id, tenant_id, set_by_tenant_id, max_permissions, updated_by, \
             updated_at) VALUES (:id, :limited, :setter, '[]', :id, :now)",
        )
        .bind("id", Uuid::now_v7())
        .bind("limited", limited)
        .bind("setter", setter)
        .bind("now", Timestamp::now())
        .execute()
        .await
        .unwrap();
        tx.sql(
            "INSERT INTO auth_delegation (tenant_id, id, child_tenant_id, role_id, org_id, reason, created_at) \
             VALUES (:setter, :id, :limited, :id, :limited, 'Care', :now)",
        )
        .bind("id", Uuid::now_v7())
        .bind("limited", limited)
        .bind("setter", setter)
        .bind("now", Timestamp::now())
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let error = migrator().up(&database).await.unwrap_err().to_string();
        let todo = format!("`DELETE /api/v1/auth/guardrails/{limited}`");
        assert!(error.contains(&todo) && error.contains(&setter.to_string()), "{error}");
        let pending = migrator().pending(&database).await.unwrap();
        assert_eq!(pending[0].name, "m0019_flat_tenants");
        let count = async |table: &str| {
            let read = all_tenants(&database).read_latest();
            let rows = read.sql(&format!("SELECT COUNT(*) FROM {table}")).all::<(i64,)>().await;
            rows.map(|rows| rows[0].0)
        };
        for table in ["auth_tenant_guardrails", "auth_delegation"] {
            assert_eq!(count(table).await.unwrap(), 1, "{table}");
        }

        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("DELETE FROM auth_tenant_guardrails").execute().await.unwrap();
        tx.commit().await.unwrap();
        migrator().up(&database).await.unwrap();
        for table in ["auth_tenant_guardrails", "auth_delegation"] {
            assert!(count(table).await.is_err(), "{table}");
        }
        migrator().down(&database, "auth", back).await.unwrap();
        for table in ["auth_tenant_guardrails", "auth_delegation"] {
            assert_eq!(count(table).await.unwrap(), 0, "{table}");
        }
        migrator().up(&database).await.unwrap();
    })
    .await
    .unwrap();
}
