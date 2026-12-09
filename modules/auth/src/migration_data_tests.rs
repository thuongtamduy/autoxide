//! Bước dữ liệu của migration đã commit: chạy lại từ ngay trước migration trên dữ
//! liệu mẫu, so trước / sau — trên database test đang chọn (SQLite hay Postgres).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::api_key::entity::KeyRow;

fn key(tenant: &TenantContext, user_id: Uuid, expires_at: Option<Timestamp>) -> KeyRow {
    KeyRow {
        records_only: false,
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        name: "old".to_owned(),
        prefix: "axk1_…".to_owned(),
        key_hash: Uuid::now_v7().to_string(),
        expires_at,
        allowed_ips: None,
        rotated_from: None,
        org_id: None,
        last_used_at: None,
        created_at: Timestamp::now(),
        kind: "human".to_owned(),
        status: "active".to_owned(),
        approved_by: None,
        approved_at: None,
    }
}

/// `m0038_api_key_networks`: key cũ chưa có hạn nhận hạn 365 ngày kể từ lúc nâng cấp; key đã có hạn giữ nguyên.
#[tokio::test]
async fn m0038_dat_han_365_ngay_cho_key_chua_co_han() {
    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (database, tenant) = (services.database.clone(), services.tenant.clone());
        let owner = crate::user::NewUser {
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
            password: None,
        };
        let owner = services
            .users
            .create(&tenant, autoxide_kernel::event::Actor::system(), owner)
            .await
            .unwrap()
            .id;
        let fixed = Timestamp::now() + Duration::from_days(7);
        let (open, dated) = (key(&tenant, owner, None), key(&tenant, owner, Some(fixed)));
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert_many([open.clone(), dated.clone()]).exec().await.unwrap();
        transaction.commit().await.unwrap();

        // Lùi về ngay trước m0038 rồi chạy lại từ đó.
        let all = crate::migration::all();
        let from = all.iter().position(|m| m.name() == "m0038_api_key_networks").unwrap();
        let steps = u32::try_from(all.len() - from).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("auth", all)]).unwrap();
        migrator.down(&database, "auth", steps).await.unwrap();
        let before = Timestamp::now();
        migrator.up(&database).await.unwrap();
        let after = Timestamp::now();

        let read = tenant.db().read();
        let got = |id: Uuid| {
            let read = &read;
            async move {
                read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await.unwrap().unwrap()
            }
        };
        let open_now = got(open.id).await.expires_at.unwrap();
        assert!(open_now >= before + Duration::from_days(365), "{open_now:?}");
        assert!(open_now <= after + Duration::from_days(365), "{open_now:?}");
        assert_eq!(got(dated.id).await.expires_at, Some(fixed));
    })
    .await
    .unwrap();
}

/// `m0058_end_user_realm`: realm `customer` ↔ `end_user` và permission `auth.customers.*` ↔
/// `auth.end_users.*`, cả lùi lẫn tiến; realm `staff` và permission khác không đổi.
#[tokio::test]
async fn m0058_doi_customer_thanh_end_user() {
    use crate::role::entity::{RolePermissionRow, RoleRow};
    use crate::user::entity::UserRow;

    TestDatabase::run(async |test| {
        let services = crate::testing::services(test).await;
        let (database, tenant) = (services.database.clone(), services.tenant.clone());
        let new_user = |email: &str| crate::user::NewUser {
            email: email.to_owned(),
            name: "Ann".to_owned(),
            password: None,
        };
        let actor = autoxide_kernel::event::Actor::system();
        let ann = services.users.create_end_user(&tenant, actor, new_user("ann@example.com"));
        let ann = ann.await.unwrap().id;
        let ada = services.users.create(&tenant, actor, new_user("ada@example.com")).await;
        let ada = ada.unwrap().id;
        let at = Timestamp::now();
        let role = RoleRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            name: "care".to_owned(),
            description: String::new(),
            all_permissions: false,
            requires_mfa: false,
            created_at: at,
            updated_at: at,
        };
        let permission = |name: &str| RolePermissionRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            role_id: role.id,
            permission: name.to_owned(),
            scope: "tenant".to_owned(),
            effect: "allow".to_owned(),
        };
        let (read, users) = (permission("auth.end_users.read"), permission("auth.users.read"));
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(role.clone()).exec().await.unwrap();
        transaction.insert_many([read.clone(), users.clone()]).exec().await.unwrap();
        transaction.commit().await.unwrap();

        let snapshot = async || {
            let db = tenant.db().read_latest();
            let realm = async |id: Uuid| {
                let row = db.find::<UserRow>().filter(UserRow::ID.eq(id)).one().await.unwrap();
                row.unwrap().realm
            };
            let name = async |id: Uuid| {
                let found = db.find::<RolePermissionRow>().filter(RolePermissionRow::ID.eq(id));
                found.one().await.unwrap().unwrap().permission
            };
            (realm(ann).await, realm(ada).await, name(read.id).await, name(users.id).await)
        };
        let now = ("end_user", "staff", "auth.end_users.read", "auth.users.read");
        let old = ("customer", "staff", "auth.customers.read", "auth.users.read");
        let owned = |(a, b, c, d): (&str, &str, &str, &str)| {
            (a.to_owned(), b.to_owned(), c.to_owned(), d.to_owned())
        };
        assert_eq!(snapshot().await, owned(now));

        let all = crate::migration::all();
        let from = all.iter().position(|m| m.name() == "m0058_end_user_realm").unwrap();
        let steps = u32::try_from(all.len() - from).unwrap();
        let migrator = Migrator::new(vec![ModuleMigrations::new("auth", all)]).unwrap();
        migrator.down(&database, "auth", steps).await.unwrap();
        assert_eq!(snapshot().await, owned(old));
        migrator.up(&database).await.unwrap();
        assert_eq!(snapshot().await, owned(now));
    })
    .await
    .unwrap();
}
